//! 可选下载本地语音模型，不随桌面安装包分发。只在 --voice-setup 或 --desktop-voice 时联网。
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use std::{fs, path::Path, time::{Duration, Instant}};
use tokio::io::AsyncWriteExt;

struct Asset {
    title: &'static str,
    filename: &'static str,
    url: &'static str,
    root: Option<&'static str>,
    marker: &'static str,
    size: &'static str,
}

const ASSETS: &[Asset] = &[
    Asset {
        title: "SenseVoice 中文语音识别",
        filename: "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2",
        root: Some("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"),
        marker: "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/model.int8.onnx",
        size: "约 170 MB",
    },
    Asset {
        title: "Silero 人声检测",
        filename: "silero_vad.onnx",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx",
        root: None,
        marker: "silero_vad.onnx",
        size: "约 0.6 MB",
    },
    Asset {
        title: "Kokoro 中文语音合成",
        filename: "kokoro-multi-lang-v1_1.tar.bz2",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_1.tar.bz2",
        root: Some("kokoro-multi-lang-v1_1"),
        marker: "kokoro-multi-lang-v1_1/model.onnx",
        size: "约 330 MB",
    },
];

fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(archive)
        .with_context(|| format!("打开下载文件 {}", archive.display()))?;
    let decoder = bzip2::read::BzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    archive
        .unpack(dest)
        .with_context(|| format!("解压模型到 {}", dest.display()))?;
    Ok(())
}

async fn download(url: &str, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let part = path.with_extension("part");
    let client = reqwest::Client::builder()
        .user_agent(format!("D2BuddyAI/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("连接下载地址失败 {url}"))?
        .error_for_status()
        .with_context(|| format!("下载失败 {url}"))?;
    let total = response.content_length();
    let mut stream = response.bytes_stream();
    let mut file = tokio::fs::File::create(&part).await?;
    let mut received = 0u64;
    let mut shown = Instant::now() - Duration::from_secs(10);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("下载中途断开")?;
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        if shown.elapsed() >= Duration::from_secs(3) {
            match total {
                Some(total) if total > 0 => println!(
                    "[voice-setup] 已下载 {:.1} / {:.1} MB（{}%）",
                    received as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0,
                    received.saturating_mul(100) / total
                ),
                _ => println!(
                    "[voice-setup] 已下载 {:.1} MB",
                    received as f64 / 1_048_576.0
                ),
            }
            shown = Instant::now();
        }
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    tokio::fs::rename(&part, path).await?;
    println!(
        "[voice-setup] 下载完成：{}（{:.1} MB）",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("模型"),
        received as f64 / 1_048_576.0
    );
    Ok(())
}

/// 检查并补齐本地语音所需模型。已存在的模型直接跳过。
pub(crate) async fn ensure(models_dir: &Path) -> Result<()> {
    fs::create_dir_all(models_dir)
        .with_context(|| format!("创建模型目录 {}", models_dir.display()))?;
    for asset in ASSETS {
        let marker = models_dir.join(asset.marker);
        if marker.is_file() {
            println!("[voice-setup] 已就绪：{}", asset.title);
            continue;
        }
        println!(
            "[voice-setup] 下载 {}（{}）：{}",
            asset.title, asset.size, asset.url
        );
        let archive = if let Some(root) = asset.root {
            let downloads = models_dir.join("_downloads");
            tokio::fs::create_dir_all(&downloads).await?;
            let path = downloads.join(asset.filename);
            download(asset.url, &path).await?;
            let dir = models_dir.join(root);
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
            let src = path.clone();
            let dest = models_dir.to_path_buf();
            tokio::task::spawn_blocking(move || extract(&src, &dest))
                .await
                .context("模型解压任务异常")??;
            let _ = fs::remove_file(&path);
            Some(path)
        } else {
            let path = models_dir.join(asset.filename);
            download(asset.url, &path).await?;
            None
        };
        let _ = archive;
        if !marker.is_file() {
            bail!("下载完成但未找到 {marker}，请重试", marker = marker.display());
        }
        println!("[voice-setup] 已就绪：{}", asset.title);
    }
    println!("[voice-setup] 本地语音模型已就绪：{}", models_dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bzip2_tar_archive() {
        let root = std::env::temp_dir().join(format!("d2buddy-voice-extract-{}", std::process::id()));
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
            builder.append_data(&mut header, "model-dir/model.onnx", &data[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dest = root.join("dest");
        fs::create_dir(&dest).unwrap();
        extract(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest.join("model-dir/model.onnx")).unwrap(), b"model");
        fs::remove_dir_all(root).unwrap();
    }
}
