//! 版本比较、GitHub Release 检查与校验后的更新包下载。只在玩家主动点击时联网。
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt;

pub(crate) const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_FEED: &str = "https://github.com/donaldkuck/D2BuddyAI/releases.atom";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    numbers: (u64, u64, u64),
    prerelease: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Release {
    tag: String,
    url: String,
}

fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre.to_ascii_lowercase())),
        None => (text, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        numbers: (major, minor, patch),
        prerelease: pre,
    })
}

fn newer(candidate: &Version, current: &Version) -> bool {
    if candidate.numbers != current.numbers {
        return candidate.numbers > current.numbers;
    }
    match (&candidate.prerelease, &current.prerelease) {
        (Some(next), Some(old)) => next > old,
        (None, Some(_)) => true,
        _ => false,
    }
}

fn latest_release(body: &str) -> Result<Option<Release>> {
    anyhow::ensure!(body.contains("<feed"), "更新服务返回了无法识别的数据");
    let mut best: Option<(Version, Release)> = None;
    for part in body.split("<entry>").skip(1) {
        let entry = part.split("</entry>").next().unwrap_or(part);
        let Some(link_at) = entry.find("rel=\"alternate\"") else {
            continue;
        };
        let rest = &entry[link_at..];
        let Some(href_at) = rest.find("href=\"") else {
            continue;
        };
        let url = &rest[href_at + 6..];
        let Some(end) = url.find('"') else {
            continue;
        };
        let url = &url[..end];
        let Some(tag) = url.rsplit("/tag/").next().filter(|_| url.contains("/tag/")) else {
            continue;
        };
        let Some(version) = parse_version(tag) else {
            continue;
        };
        let release = Release {
            tag: tag.to_owned(),
            url: url.to_owned(),
        };
        if best
            .as_ref()
            .is_none_or(|(old, _)| newer(&version, old))
        {
            best = Some((version, release));
        }
    }
    Ok(best.map(|(_, release)| release))
}

async fn fetch_latest() -> Result<Option<Release>> {
    let client = reqwest::Client::builder()
        .user_agent(format!("D2BuddyAI/{CURRENT_VERSION}"))
        .timeout(Duration::from_secs(8))
        .build()?;
    let response = client
        .get(RELEASES_FEED)
        .header("Accept", "application/atom+xml")
        .send()
        .await
        .context("无法连接 GitHub")?;
    let status = response.status();
    if !status.is_success() {
        anyhow::bail!("GitHub 返回 {status}");
    }
    latest_release(&response.text().await?)
}

pub(crate) async fn check_message() -> String {
    match fetch_latest().await {
        Ok(Some(release)) => match parse_version(CURRENT_VERSION) {
            Some(current)
                if parse_version(&release.tag).is_some_and(|remote| newer(&remote, &current)) =>
            {
                format!(
                    "当前版本 v{CURRENT_VERSION}。发现新版本 {}：{}",
                    release.tag, release.url
                )
            }
            _ => format!("当前已是最新版本（v{CURRENT_VERSION}）。"),
        },
        Ok(None) => format!("当前已是最新版本（v{CURRENT_VERSION}）。"),
        Err(e) => format!("检查更新失败（请检查网络后重试）：{e:#}"),
    }
}

fn current_asset_name() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("D2Buddy-Windows-portable.zip")
    } else if cfg!(target_os = "macos") {
        Some("D2Buddy-macOS.zip")
    } else {
        None
    }
}

fn checksum_for(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.trim_start_matches('*');
        if name == filename
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("打开 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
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

async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .with_context(|| format!("连接 {url} 失败"))?;
    let status = response.status();
    if !status.is_success() {
        bail!("GitHub 返回 {status}");
    }
    Ok(response.text().await?)
}

async fn download_and_verify(
    client: &reqwest::Client,
    url: &str,
    target: &Path,
    expected_sha256: &str,
) -> Result<()> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let part = target.with_extension("part");
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("连接 {url} 失败"))?;
    let status = response.status();
    if !status.is_success() {
        bail!("下载更新包失败：GitHub 返回 {status}");
    }
    let total = response.content_length();
    let mut stream = response.bytes_stream();
    let mut file = tokio::fs::File::create(&part).await?;
    let mut received = 0u64;
    let mut shown = Instant::now() - Duration::from_secs(10);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("下载更新包中断，请重试")?;
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        if shown.elapsed() >= Duration::from_secs(2) {
            match total {
                Some(total) if total > 0 => println!(
                    "[update] 已下载 {:.1} / {:.1} MB（{}%）",
                    received as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0,
                    received.saturating_mul(100) / total
                ),
                _ => println!(
                    "[update] 已下载 {:.1} MB",
                    received as f64 / 1_048_576.0
                ),
            }
            shown = Instant::now();
        }
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    let part_for_hash = part.clone();
    let actual = tokio::task::spawn_blocking(move || sha256_file(&part_for_hash))
        .await
        .context("更新包校验任务异常")??;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        let _ = tokio::fs::remove_file(&part).await;
        bail!("更新包 SHA-256 校验失败，已删除下载文件，请重试或前往发布页手动下载");
    }
    if target.exists() {
        let _ = tokio::fs::remove_file(target).await;
    }
    tokio::fs::rename(&part, target).await?;
    println!(
        "[update] 更新包已通过 SHA-256 校验：{}（{:.1} MB）",
        target.display(),
        received as f64 / 1_048_576.0
    );
    Ok(())
}

async fn try_download_update() -> Result<String> {
    let Some(release) = fetch_latest().await? else {
        bail!("更新服务没有可用版本");
    };
    let is_newer = parse_version(CURRENT_VERSION)
        .zip(parse_version(&release.tag))
        .is_some_and(|(current, remote)| newer(&remote, &current));
    if !is_newer {
        return Ok(format!("当前已是最新版本（v{CURRENT_VERSION}）。"));
    }
    let Some(asset) = current_asset_name() else {
        return Ok(format!(
            "发现新版本 {}，当前平台请在发布页下载：{}",
            release.tag, release.url
        ));
    };
    let base = format!(
        "https://github.com/donaldkuck/D2BuddyAI/releases/download/{}",
        release.tag
    );
    let client = reqwest::Client::builder()
        .user_agent(format!("D2BuddyAI/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .build()?;
    let sums = fetch_text(&client, &format!("{base}/SHA256SUMS.txt"))
        .await
        .with_context(|| {
            format!(
                "新版本 {} 缺少 SHA256SUMS.txt，已取消下载；请到发布页手动下载",
                release.tag
            )
        })?;
    let expected = checksum_for(&sums, asset).with_context(|| {
        format!("校验文件中没有 {asset}，已取消下载；请到发布页手动下载")
    })?;
    let tag_file = release.tag.trim_start_matches(['v', 'V']);
    let stem = asset.strip_suffix(".zip").unwrap_or(asset);
    let target = crate::profile::downloads_dir().join(format!("{stem}-{tag_file}.zip"));
    let url = format!("{base}/{asset}");
    println!(
        "[update] 发现新版本 {}，正在下载并校验 {asset} ...",
        release.tag
    );
    download_and_verify(&client, &url, &target, &expected).await?;
    Ok(format!(
        "新版本 {} 已下载并通过 SHA-256 校验：{}\n解压后替换旧版即可。发布页：{}",
        release.tag,
        target.display(),
        release.url
    ))
}

pub(crate) async fn download_message() -> String {
    match try_download_update().await {
        Ok(message) => message,
        Err(e) => format!("检查或下载更新失败：{e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_prereleases() {
        let stable = parse_version("v0.2.0").unwrap();
        let preview = parse_version("0.2.0-beta.2").unwrap();
        let older = parse_version("0.1.9").unwrap();
        assert!(newer(&stable, &older));
        assert!(newer(&preview, &older));
        assert!(newer(&stable, &preview));
        assert!(!newer(&preview, &stable));
        assert!(!newer(&preview, &preview));
        assert!(parse_version("nightly").is_none());
    }

    #[test]
    fn picks_latest_release_from_atom_feed() {
        let body = r#"<feed xmlns="http://www.w3.org/2005/Atom">
            <entry>
              <link rel="alternate" type="text/html" href="https://github.com/donaldkuck/D2BuddyAI/releases/tag/v0.2.0-beta.1"/>
            </entry>
            <entry>
              <link rel="alternate" type="text/html" href="https://github.com/donaldkuck/D2BuddyAI/releases/tag/v0.3.0"/>
            </entry>
            <entry>
              <link rel="alternate" type="text/html" href="https://github.com/donaldkuck/D2BuddyAI/releases/tag/v0.1.0"/>
            </entry>
        </feed>"#;
        let latest = latest_release(body).unwrap().unwrap();
        assert_eq!(latest.tag, "v0.3.0");
        assert_eq!(
            latest.url,
            "https://github.com/donaldkuck/D2BuddyAI/releases/tag/v0.3.0"
        );
        assert!(latest_release("<html>rate limited</html>").is_err());
    }

    #[test]
    fn parses_checksum_file_for_requested_asset() {
        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.zip\n\
                    BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA *D2Buddy-macOS.zip\n";
        assert_eq!(
            checksum_for(sums, "D2Buddy-macOS.zip").as_deref(),
            Some("baaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(checksum_for(sums, "missing.zip"), None);
        assert_eq!(checksum_for("xyz  D2Buddy-macOS.zip\n", "D2Buddy-macOS.zip"), None);
    }

    async fn serve_once(body: &'static [u8]) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 2048];
            let _ = socket.read(&mut request).await.unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(header.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
        });
        (format!("http://{addr}/asset.zip"), handle)
    }

    #[tokio::test]
    async fn downloaded_update_is_verified_before_install_location() {
        let dir = std::env::temp_dir().join(format!("d2buddy-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let body: &'static [u8] = b"verified update bytes";
        let digest = {
            let mut hasher = Sha256::new();
            hasher.update(body);
            let finalized = hasher.finalize();
            let bytes: &[u8] = finalized.as_ref();
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        let client = reqwest::Client::new();
        let (url, server) = serve_once(body).await;
        let target = dir.join("update.zip");
        download_and_verify(&client, &url, &target, &digest)
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), body);

        let bad_target = dir.join("bad.zip");
        let (url, server) = serve_once(body).await;
        let error = download_and_verify(&client, &url, &bad_target, &"0".repeat(64))
            .await
            .unwrap_err();
        server.await.unwrap();
        assert!(error.to_string().contains("SHA-256"));
        assert!(!bad_target.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
