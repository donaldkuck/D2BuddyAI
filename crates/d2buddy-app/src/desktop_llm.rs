use super::{HttpLlm, HttpLlmConfig, TextLlm};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Account {
    endpoint: String,
    model: String,
    key: String,
}

fn entry() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new("D2BuddyAI", "desktop-llm")?)
}

fn read(store: &keyring::Entry) -> Result<Option<Account>> {
    match store.get_password() {
        Ok(data) => Ok(Some(serde_json::from_str(&data)?)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Account {
    fn client(&self) -> Result<HttpLlm> {
        HttpLlm::new(HttpLlmConfig {
            base_url: self.endpoint.clone(),
            model: self.model.clone(),
            api_key: (!self.key.is_empty()).then(|| self.key.clone()),
            timeout_secs: 30,
            temperature: 0.3,
        })
    }
}

pub fn configured() -> Result<Option<HttpLlm>> {
    read(&entry()?)?
        .map(|a| {
            let client = a.client()?;
            println!("[llm] 使用已配置的 AI 模型 {}", a.model);
            Ok(client)
        })
        .transpose()
}

fn parse(input: &str, saved: Option<Account>) -> Result<Account> {
    let mut lines = input.lines();
    let endpoint = lines
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/chat/completions")
        .trim_end_matches('/')
        .to_owned();
    let model = lines.next().unwrap_or_default().trim().to_owned();
    let mut key = lines.next().unwrap_or_default().trim().to_owned();
    ensure!(
        lines.next().is_none() && !model.is_empty() && !model.contains(char::is_control),
        "请填写模型名称"
    );
    let url = url::Url::parse(&endpoint).map_err(|_| anyhow::anyhow!("请填写完整的 API 地址"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    ensure!(
        (url.scheme() == "https" || local && url.scheme() == "http")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !endpoint.contains(char::is_whitespace),
        "请使用 HTTPS 地址（本机可用 HTTP），不要在地址中填写密钥或查询参数"
    );
    if key.is_empty() {
        if let Some(old) = saved.filter(|a| a.endpoint == endpoint) {
            key = old.key;
        }
    }
    ensure!(local || !key.is_empty(), "请填写该地址的 API Key");
    ensure!(
        !key.contains(char::is_whitespace) && !key.contains(char::is_control),
        "请检查 API Key 格式"
    );
    Ok(Account {
        endpoint,
        model,
        key,
    })
}

// The GUI only receives public fields and fixed messages. Never forward provider errors.
pub async fn command(action: &str) -> Result<String> {
    let input = if action == "--ai-save" {
        std::io::read_to_string(std::io::stdin())?
    } else {
        String::new()
    };
    execute(action, &input, &entry()?).await
}

async fn execute(action: &str, input: &str, store: &keyring::Entry) -> Result<String> {
    match action {
        "--ai-get" => Ok(read(store)?
            .map(|a| format!("{}\n{}", a.endpoint, a.model))
            .unwrap_or_default()),
        "--ai-clear" => {
            match store.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => (),
                Err(e) => return Err(e.into()),
            }
            Ok("OK 已清除桌面配置，启动教练前请确认已有可用模型".into())
        }
        "--ai-save" => {
            let account = match parse(input, read(store)?) {
                Ok(a) => a,
                Err(e) => return Ok(e.to_string()),
            };
            let start = std::time::Instant::now();
            let result = account.client()?.complete("Reply only OK").await;
            if !matches!(result, Ok(ref text) if !text.trim().is_empty()) {
                return Ok("连接失败，请检查网络、地址、模型、密钥和余额。原配置未变。".into());
            }
            let ms = start.elapsed().as_millis();
            store.set_password(&serde_json::to_string(&account)?)?;
            Ok(format!(
                "OK 连接成功（{ms} 毫秒），已保存。下次启动教练生效。"
            ))
        }
        _ => anyhow::bail!("unknown action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_is_bound_to_endpoint() {
        let saved = || parse("https://example.org/v1/chat/completions\nm\nsecret", None).unwrap();
        assert_eq!(
            parse("https://example.org/v1/\nx\n", Some(saved()))
                .unwrap()
                .key,
            "secret"
        );
        assert!(parse("https://other.example.org\nx\n", Some(saved())).is_err());
        assert!(parse("http://example.org\nx\nk", None).is_err());
        assert!(parse("https://example.org?key=k\nx\nk", None).is_err());
        assert!(parse("http://127.0.0.1:11434/v1\nx\n", Some(saved()))
            .unwrap()
            .key
            .is_empty());
    }

    #[tokio::test]
    async fn test_before_save_and_clear() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let store =
            keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        let task = tokio::spawn(async move {
            for status in ["200 OK", "401 Unauthorized"] {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                assert!(request.starts_with("post /v1/chat/completions "));
                assert!(request.contains("authorization: bearer sample-key"));
                let body = r#"{"choices":[{"message":{"content":"OK"}}]}"#;
                socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        assert!(
            execute("--ai-save", &format!("{url}\nfirst\nsample-key"), &store)
                .await
                .unwrap()
                .starts_with("OK ")
        );
        assert!(!execute("--ai-save", &format!("{url}\nsecond\n"), &store)
            .await
            .unwrap()
            .starts_with("OK "));
        task.await.unwrap();
        assert_eq!(
            execute("--ai-get", "", &store).await.unwrap(),
            format!("{url}\nfirst")
        );
        execute("--ai-clear", "", &store).await.unwrap();
        assert!(read(&store).unwrap().is_none());
    }
}
