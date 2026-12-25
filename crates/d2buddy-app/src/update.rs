//! 版本比较与 GitHub Release 检查。只在玩家主动点击时联网。
use anyhow::{Context, Result};
use std::time::Duration;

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
}
