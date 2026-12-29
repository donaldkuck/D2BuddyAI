//! Read-only desktop coaching. One child per caption, without microphone access.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tokio::process::Child;

#[cfg(any(windows, target_os = "macos"))]
async fn speak(text: &str) -> std::io::Result<Child> {
    use std::process::Stdio;
    use tokio::{io::AsyncWriteExt, process::Command};
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("/usr/bin/say");
    #[cfg(target_os = "macos")]
    cmd.args(["-v", "Tingting", "-r", "220"]);
    #[cfg(windows)]
    let mut cmd = Command::new("powershell.exe");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000).args(["-NoProfile","-NonInteractive","-Command",r#"
$ErrorActionPreference='Stop'
[Console]::InputEncoding=[Text.Encoding]::UTF8
Add-Type -AssemblyName System.Speech
$s=New-Object System.Speech.Synthesis.SpeechSynthesizer
$v=$s.GetInstalledVoices() | Where-Object { $_.Enabled -and $_.VoiceInfo.Culture.Name -like 'zh-*' } | Select-Object -First 1
if (!$v) {exit 2}
$s.SelectVoice($v.VoiceInfo.Name)
$s.Speak([Console]::In.ReadToEnd())
"#]);
    let mut child = cmd
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .await?;
    Ok(child)
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn speak(_: &str) -> std::io::Result<Child> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[derive(Default)]
pub struct Narration {
    child: Option<Child>,
    pages: VecDeque<String>,
    page: String,
    until: Option<Instant>,
    pub muted: bool,
}

impl Narration {
    pub fn clear(&mut self) {
        *self = Self {
            muted: self.muted,
            ..Default::default()
        };
    }
    pub fn begin(&mut self, line: &str) {
        self.clear();
        for sentence in line.split_inclusive(['。', '！', '？', '；']) {
            let mut chars = sentence.trim().chars().peekable();
            while chars.peek().is_some() {
                self.pages.push_back(chars.by_ref().take(36).collect());
            }
        }
    }
    pub fn current(&self) -> &str {
        &self.page
    }
    pub fn busy(&self) -> bool {
        self.child.is_some() || !self.pages.is_empty() || self.until.is_some()
    }
    pub async fn tick(&mut self, hold: Duration) -> bool {
        let now = Instant::now();
        if let Some(p) = self.child.as_mut() {
            match p.try_wait() {
                Ok(None) => return false,
                Ok(Some(status)) if status.success() => self.until = Some(now + hold),
                _ => self.failed(now, hold),
            }
            self.child = None;
            if !self.muted && !self.pages.is_empty() {
                self.until = None;
            }
        }
        if self.until.is_some_and(|t| now < t) {
            return false;
        }
        self.until = None;
        self.page = self.pages.pop_front().unwrap_or_default();
        if !self.page.is_empty() {
            if self.muted {
                self.until = Some(now + hold)
            } else {
                match speak(&self.page).await {
                    Ok(child) => self.child = Some(child),
                    Err(_) => self.failed(now, hold),
                }
            }
        }
        true
    }
    fn failed(&mut self, now: Instant, hold: Duration) {
        eprintln!("系统中文语音不可用，已切换文字。请检查系统中文语音包。");
        self.muted = true;
        self.until = Some(now + hold);
    }
}

#[tokio::test]
async fn pages_and_cancel() {
    let mut n = Narration {
        muted: true,
        ..Default::default()
    };
    n.begin("先收线。再集合。");
    assert!(n.tick(Duration::ZERO).await);
    assert_eq!(n.current(), "先收线。");
    n.tick(Duration::from_secs(4)).await;
    assert_eq!(n.current(), "再集合。");
    n.clear();
    assert!(!n.busy() && n.current().is_empty());
}
