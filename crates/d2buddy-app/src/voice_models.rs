//! 可选下载本地语音模型，不随桌面安装包分发。只在 --voice-setup 或 --desktop-voice 时联网。
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy)]
struct Asset {
    title: &'static str,
    filename: &'static str,
    url: &'static str,
    root: Option<&'static str>,
    marker: &'static str,
    size: u64,
    extracted: u64,
    sha256: &'static str,
}

const MIB: u64 = 1024 * 1024;

const CORE_ASSETS: &[Asset] = &[
    Asset {
        title: "SenseVoice 中文语音识别",
        filename: "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2",
        root: Some("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"),
        marker: "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/model.int8.onnx",
        size: 163_002_883,
        extracted: 260_000_000,
        sha256: "7d1efa2138a65b0b488df37f8b89e3d91a60676e416f515b952358d83dfd347e",
    },
    Asset {
        title: "Silero 人声检测",
        filename: "silero_vad.onnx",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx",
        root: None,
        marker: "silero_vad.onnx",
        size: 643_854,
        extracted: 0,
        sha256: "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
    },
    Asset {
        title: "Kokoro 中文语音合成",
        filename: "kokoro-multi-lang-v1_1.tar.bz2",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_1.tar.bz2",
        root: Some("kokoro-multi-lang-v1_1"),
        marker: "kokoro-multi-lang-v1_1/model.onnx",
        size: 364_855_331,
        extracted: 450_000_000,
        sha256: "b78e1ac42b852e839cceaafbe88f66806bf5860992d1d7b9a3f2ad1198427aed",
    },
];

const KWS_ZH: Asset = Asset {
    title: "中文唤醒词模型",
    filename: "sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01.tar.bz2",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01.tar.bz2",
    root: Some("sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01"),
    marker: "sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01/encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx",
    size: 32_654_866,
    extracted: 45_000_000,
    sha256: "b2f7c89690dc8ce4c6ed6afeab7cd800c36ad1421fb6b6302b4a4b194cf7f35f",
};

const KWS_EN: Asset = Asset {
    title: "英文唤醒词模型",
    filename: "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
    root: Some("sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01"),
    marker: "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    size: 17_626_723,
    extracted: 30_000_000,
    sha256: "f170013b4716e41b62b9bfd809687c207cef798ef9bc6534d524e17af9b6561a",
};

fn wanted_assets(wake_word: Option<&str>) -> Vec<&'static Asset> {
    let mut assets: Vec<&'static Asset> = CORE_ASSETS.iter().collect();
    match wake_word {
        Some(word) if crate::profile::wake_word_is_english(word) => assets.push(&KWS_EN),
        Some(_) => assets.push(&KWS_ZH),
        None => {}
    }
    assets
}

fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let file =
        fs::File::open(archive).with_context(|| format!("打开下载文件 {}", archive.display()))?;
    let decoder = bzip2::read::BzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    archive
        .unpack(dest)
        .with_context(|| format!("解压模型到 {}", dest.display()))?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("打开 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; MIB as usize];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let bytes: &[u8] = digest.as_ref();
    let mut out = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut out, "{byte:02x}").expect("writing hex to string");
    }
    Ok(out)
}

fn verify_asset(path: &Path, asset: &Asset) -> Result<()> {
    let size = fs::metadata(path)
        .with_context(|| format!("读取下载文件大小失败：{}", path.display()))?
        .len();
    if size != asset.size {
        bail!(
            "文件大小不符（实际 {} 字节，应为 {} 字节）",
            size,
            asset.size
        );
    }
    let actual = sha256_file(path)?;
    if actual != asset.sha256 {
        bail!("SHA-256 校验失败（实际 {actual}，应为 {}）", asset.sha256);
    }
    Ok(())
}

fn parse_free_kb(text: &str) -> Option<u64> {
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    fields.get(3)?.parse::<u64>().ok()?.checked_mul(1024)
}

#[cfg(unix)]
fn available_space(path: &Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .arg("-Pk")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_free_kb(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(windows)]
fn available_space(path: &Path) -> Option<u64> {
    let escaped = path.display().to_string().replace('\'', "''");
    let script = format!(
        "[System.IO.DriveInfo]::new([System.IO.Path]::GetPathRoot('{escaped}')).AvailableFreeSpace"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[cfg(not(any(unix, windows)))]
fn available_space(_path: &Path) -> Option<u64> {
    None
}

fn check_space(models_dir: &Path, assets: &[&Asset]) -> Result<()> {
    let needed: u64 = assets
        .iter()
        .filter(|asset| !models_dir.join(asset.marker).is_file())
        .map(|asset| {
            let part = models_dir
                .join("_downloads")
                .join(asset.filename)
                .with_extension("part");
            let partial = fs::metadata(&part).map_or(0, |m| m.len());
            let remaining_download = asset.size.saturating_sub(partial);
            remaining_download + asset.extracted
        })
        .sum::<u64>();
    if needed == 0 {
        return Ok(());
    }
    let needed = needed.saturating_add(64 * MIB);
    let Some(free) = available_space(models_dir) else {
        return Ok(());
    };
    if free < needed {
        bail!(
            "磁盘空间不足：下载和解压语音模型约需 {} MB，当前可用 {} MB。请清理磁盘后重试。",
            needed.div_ceil(MIB),
            free / MIB
        );
    }
    println!(
        "[voice-setup] 磁盘可用 {} MB，本次下载和解压约需 {} MB",
        free / MIB,
        needed.div_ceil(MIB)
    );
    Ok(())
}

async fn send_download(
    client: &reqwest::Client,
    url: &str,
    start: u64,
) -> Result<reqwest::Response> {
    let mut request = client
        .get(url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity");
    if start > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={start}-"));
    }
    request
        .send()
        .await
        .with_context(|| format!("连接下载地址失败 {url}"))
}

async fn download(url: &str, part: &Path, expected_size: u64) -> Result<()> {
    if let Some(parent) = part.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let existing = tokio::fs::metadata(part).await.map_or(0, |m| m.len());
    if existing == expected_size && expected_size > 0 {
        return Ok(());
    }
    let existing = if existing > expected_size {
        let _ = tokio::fs::remove_file(part).await;
        0
    } else {
        existing
    };
    let client = reqwest::Client::builder()
        .user_agent(format!("D2BuddyAI/{}", env!("CARGO_PKG_VERSION")))
        .read_timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let mut response = send_download(&client, url, existing).await?;
    if existing > 0 && response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        println!("[voice-setup] 续传位置已失效，重新下载");
        let _ = tokio::fs::remove_file(part).await;
        response = send_download(&client, url, 0).await?;
    }
    let append = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let resume_from = if append { existing } else { 0 };
    let response = response
        .error_for_status()
        .with_context(|| format!("下载失败 {url}"))?;
    let headers = response.headers();
    let mime = headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if mime.starts_with("text/") || mime.contains("json") || mime.contains("html") {
        bail!("下载返回了网页或错误信息（{mime}），请检查代理或网络后重试");
    }
    if append {
        let range = format!("bytes {existing}-{}/{}", expected_size - 1, expected_size);
        if existing == 0
            || headers
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                != Some(range.as_str())
        {
            bail!("代理或服务器返回的续传范围错误，未写入本次数据，请检查代理后重试");
        }
    } else if response.status() != reqwest::StatusCode::OK {
        bail!("下载响应异常：{}", response.status());
    }
    if let Some(len) = response.content_length() {
        let needed = expected_size - resume_from;
        if len != needed {
            bail!(
                "下载响应大小异常（返回 {len} 字节，需要 {needed} 字节），请检查代理或网络后重试"
            );
        }
    }
    if existing > 0 && !append {
        println!("[voice-setup] 服务端未提供续传，改为从头下载");
    } else if append {
        println!(
            "[voice-setup] 从 {:.1} MB 处继续下载",
            resume_from as f64 / MIB as f64
        );
    }
    let mut stream = response.bytes_stream();
    let mut file = if append {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .await?
    } else {
        tokio::fs::File::create(part).await?
    };
    let mut received = resume_from;
    let mut shown = Instant::now() - Duration::from_secs(10);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("下载中途断开，可重试以续传")?;
        if chunk.len() as u64 > expected_size - received {
            bail!("下载数据超出模型大小，请检查代理后重试");
        }
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        if shown.elapsed() >= Duration::from_secs(3) {
            println!(
                "[voice-setup] 已下载 {:.1} / {:.1} MiB（{}%）",
                received as f64 / MIB as f64,
                expected_size as f64 / MIB as f64,
                (received * 100 / expected_size).min(99)
            );
            shown = Instant::now();
        }
    }
    file.flush().await?;
    file.sync_all().await?;
    if received != expected_size {
        bail!("下载未完成（{received}/{expected_size} 字节），已保留临时文件，重试可续传");
    }
    Ok(())
}

async fn ensure_download(asset: &Asset, path: &Path) -> Result<()> {
    let asset = *asset;
    if let Ok(meta) = tokio::fs::metadata(path).await {
        if meta.len() == asset.size {
            let src = path.to_path_buf();
            if tokio::task::spawn_blocking(move || verify_asset(&src, &asset))
                .await
                .unwrap_or_else(|e| Err(e.into()))
                .is_ok()
            {
                println!("[voice-setup] 复用已校验的下载：{}", asset.title);
                return Ok(());
            }
        }
        let _ = tokio::fs::remove_file(path).await;
    }
    let part = path.with_extension("part");
    download(asset.url, &part, asset.size).await?;
    println!("[voice-setup] 正在校验 {} 的 SHA-256", asset.title);
    let src = part.clone();
    let verified = tokio::task::spawn_blocking(move || verify_asset(&src, &asset))
        .await
        .unwrap_or_else(|e| Err(e.into()));
    if let Err(e) = verified {
        tokio::fs::remove_file(&part).await?;
        return Err(e).with_context(|| format!("{} 校验失败，已删除文件，请重试", asset.title));
    }
    tokio::fs::rename(&part, path).await?;
    println!("[voice-setup] 下载完成并通过校验：{}", asset.title);
    Ok(())
}

/// 检查并补齐本地语音所需模型。已存在的模型直接跳过；断开后重试可续传。
/// `wake_word` 为 Some 时额外准备对应语言的唤醒词模型。
pub(crate) async fn ensure(models_dir: &Path, wake_word: Option<&str>) -> Result<()> {
    fs::create_dir_all(models_dir)
        .with_context(|| format!("创建模型目录 {}", models_dir.display()))?;
    let assets = wanted_assets(wake_word);
    check_space(models_dir, &assets)?;
    for asset in assets {
        let marker = models_dir.join(asset.marker);
        if marker.is_file() && (asset.root.is_some() || verify_asset(&marker, asset).is_ok()) {
            println!("[voice-setup] 已就绪：{}", asset.title);
            continue;
        }
        println!(
            "[voice-setup] 准备 {}（下载 {:.0} MB）：{}",
            asset.title,
            asset.size as f64 / MIB as f64,
            asset.url
        );
        if let Some(root) = asset.root {
            let downloads = models_dir.join("_downloads");
            tokio::fs::create_dir_all(&downloads).await?;
            let archive = downloads.join(asset.filename);
            ensure_download(asset, &archive).await?;
            let dir = models_dir.join(root);
            let staging = downloads.join(format!("{root}.unpacking"));
            if staging.exists() {
                fs::remove_dir_all(&staging)?;
            }
            let src = archive.clone();
            let dest = staging.clone();
            println!("[voice-setup] 正在解压 {}", asset.title);
            tokio::task::spawn_blocking(move || extract(&src, &dest))
                .await
                .context("模型解压任务异常")??;
            if !staging.join(asset.marker).is_file() {
                bail!("解压后缺少模型文件：{}", asset.marker);
            }
            if dir.exists() {
                fs::remove_dir_all(&dir)?;
            }
            fs::rename(staging.join(root), dir)?;
            let _ = fs::remove_dir(&staging);
            let _ = fs::remove_file(&archive);
        } else {
            let path = models_dir.join(asset.filename);
            ensure_download(asset, &path).await?;
        }
        if !marker.is_file() {
            bail!(
                "下载完成但未找到 {marker}，请重试",
                marker = marker.display()
            );
        }
        println!("[voice-setup] 已就绪：{}", asset.title);
    }
    println!("[voice-setup] 本地语音模型已就绪：{}", models_dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset_for(size: u64, sha256: &'static str) -> Asset {
        Asset {
            title: "test",
            filename: "test.bin",
            url: "http://127.0.0.1/test",
            root: None,
            marker: "test.bin",
            size,
            extracted: 0,
            sha256,
        }
    }

    #[test]
    fn extracts_bzip2_tar_archive() {
        let root =
            std::env::temp_dir().join(format!("d2buddy-voice-extract-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("sample.tar.bz2");
        {
            let file = fs::File::create(&archive).unwrap();
            let encoder = bzip2::write::BzEncoder::new(file, bzip2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            let mut header = tar::Header::new_gnu();
            let data = b"model";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "model-dir/model.onnx", &data[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dest = root.join("dest");
        fs::create_dir(&dest).unwrap();
        extract(&archive, &dest).unwrap();
        assert_eq!(
            fs::read(dest.join("model-dir/model.onnx")).unwrap(),
            b"model"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sha256_detects_bad_download() {
        let root = std::env::temp_dir().join(format!("d2buddy-voice-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("model.bin");
        fs::write(&path, b"abc").unwrap();
        let good = asset_for(
            3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        );
        verify_asset(&path, &good).unwrap();
        let wrong_hash = asset_for(3, "0000");
        assert!(verify_asset(&path, &wrong_hash).is_err());
        let wrong_size = asset_for(4, good.sha256);
        assert!(verify_asset(&path, &wrong_size).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wanted_assets_include_matching_wake_word_model() {
        assert_eq!(wanted_assets(None).len(), 3);
        let zh = wanted_assets(Some("小布丁"));
        assert_eq!(zh.len(), 4);
        assert!(zh[3].marker.contains("wenetspeech"));
        let en = wanted_assets(Some("hey buddy"));
        assert_eq!(en.len(), 4);
        assert!(en[3].marker.contains("gigaspeech"));
    }

    #[test]
    fn parses_available_space() {
        assert_eq!(
            parse_free_kb("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk 100 40 60 40% /tmp\n"),
            Some(60 * 1024)
        );
        assert_eq!(parse_free_kb(""), None);
    }

    #[tokio::test]
    async fn resumes_partial_download_with_range() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root =
            std::env::temp_dir().join(format!("d2buddy-voice-resume-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("model.bin");
        let part = path.with_extension("part");
        fs::write(&part, b"hello ").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 2048];
            let n = socket.read(&mut request).await.unwrap();
            let text = String::from_utf8_lossy(&request[..n]).to_ascii_lowercase();
            assert!(text.contains("range: bytes=6-"), "{text}");
            socket
                .write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 5\r\nContent-Range: bytes 6-10/11\r\nConnection: close\r\n\r\nworld")
                .await
                .unwrap();
        });
        download(&format!("http://{addr}/model.bin"), &part, 11)
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(fs::read(&part).unwrap(), b"hello world");
        assert!(!path.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rejects_proxy_errors_and_keeps_resumable_bytes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let part = std::env::temp_dir().join(format!("d2-proxy-{}.part", std::process::id()));
        for (reply, retained) in [
            ("200 OK\r\nContent-Type: text/html\r\n\r\n<html>", "abc"),
            ("200 OK\r\nContent-Length: 2\r\n\r\nok", "abc"),
            (
                "206 Partial Content\r\nContent-Range: bytes 0-2/6\r\n\r\nabc",
                "abc",
            ),
            (
                "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\n\r\nde",
                "abcde",
            ),
            ("200 OK\r\n\r\nabcdefg", ""),
        ] {
            fs::write(&part, "abc").unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                socket.read(&mut [0; 2048]).await.unwrap();
                socket
                    .write_all(format!("HTTP/1.1 {reply}").as_bytes())
                    .await
                    .unwrap();
            });
            assert!(download(&format!("http://{addr}/"), &part, 6)
                .await
                .is_err());
            server.await.unwrap();
            assert_eq!(fs::read_to_string(&part).unwrap(), retained);
        }
        fs::remove_file(part).unwrap();
    }

    #[tokio::test]
    async fn only_publish_verified_file() {
        let path = std::env::temp_dir().join(format!("d2-verified-{}.bin", std::process::id()));
        let part = path.with_extension("part");
        let asset = asset_for(
            3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        );
        fs::write(&part, "bad").unwrap();
        assert!(ensure_download(&asset, &path).await.is_err());
        assert!(!path.exists() && !part.exists());
        fs::write(&part, "abc").unwrap();
        ensure_download(&asset, &path).await.unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        fs::remove_file(path).unwrap();
    }
}
