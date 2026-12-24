//! 直接测试发布给玩家的 CLI 路径。运行目录没有游戏、装备缓存、语音模型或英雄库。
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, config: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("d2buddy-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fixture = Self(dir);
        fs::write(fixture.0.join("config.toml"), config).unwrap();
        image::RgbaImage::from_pixel(240, 160, image::Rgba([220, 20, 30, 255]))
            .save(fixture.0.join("frame.png"))
            .unwrap();
        fixture
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_d2buddy-ai"));
        cmd.current_dir(&self.0)
            .args(["--vision-test", "--vision-input", "frame.png"]);
        cmd
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn replay_uses_local_cv_when_disabled_and_does_not_touch_input() {
    let dir = Fixture::new("replay", "[vision]\nenabled=false\nprovider='vlm'");
    let out = dir.command().output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("240x160") && text.contains("local_cv") && text.contains("右上"),
        "{text}"
    );
    assert!(!text.contains("[voice]") && !text.contains("[meta]"));
    assert!(!dir.0.join("models").exists());
    let original = fs::read(dir.0.join("frame.png")).unwrap();
    let conflict = dir
        .command()
        .args(["--vision-save", "frame.png"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert_eq!(fs::read(dir.0.join("frame.png")).unwrap(), original);
    fs::remove_file(dir.0.join("frame.png")).unwrap();
    let missing = dir.command().output().unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("无法读取截图"));
}

#[cfg(feature = "voice-vision")]
#[tokio::test]
async fn vlm_override_posts_to_configured_endpoint_and_reports_failures() {
    use axum::{http::HeaderMap, routing::post, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let dir = Fixture::new("vlm", &format!(
        "[llm]\napi_key_env='FAKE_TEST_KEY'\n[vision]\nvlm_base_url='{base}/v1'\nvlm_model='mock-vision'"
    ));
    let router = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, body: String| async move {
            assert!(!headers.contains_key("authorization"));
            assert!(body.contains("mock-vision") && body.contains("data:image/jpeg;base64,"));
            r#"{"choices":[{"message":{"content":"{\"minimap_summary\":\"右上红多\"}"}}]}"#
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let call = || {
        let mut cmd = tokio::process::Command::from(dir.command());
        cmd.env("FAKE_TEST_KEY", "do-not-forward")
            .env("NO_PROXY", "127.0.0.1")
            .args(["--vision-provider", "vlm"]);
        cmd
    };
    let out = call().output().await.unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("右上红多"));
    assert!(String::from_utf8_lossy(&out.stderr).contains(&base));
    fs::write(
        dir.0.join("config.toml"),
        format!("[vision]\nvlm_base_url='{base}/missing'"),
    )
    .unwrap();
    let failed = call().output().await.unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("404"));
    server.abort();
}
