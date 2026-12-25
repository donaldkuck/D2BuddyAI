use anyhow::{ensure, Result};
use std::{fs, net::TcpStream, process::Command, time::Duration};

// Steam localconfig.vdf places LaunchOptions directly inside the app block.
fn launch_flag(text: &str) -> Option<bool> {
    let mut stack = Vec::new();
    let mut key = "";
    let mut result = None;
    for line in text.lines().map(str::trim) {
        match line {
            "{" => stack.push(key),
            "}" => {
                stack.pop();
            }
            _ => {
                let mut parts = line.split('"').skip(1).step_by(2);
                key = parts.next().unwrap_or_default();
                if stack.last() == Some(&"570") {
                    result = Some(false);
                    if key.eq_ignore_ascii_case("LaunchOptions") {
                        return Some(
                            parts
                                .next()?
                                .split_whitespace()
                                .any(|arg| arg == "-gamestateintegration"),
                        );
                    }
                }
            }
        }
    }
    result
}

fn uri_matches(text: &str, port: u16) -> bool {
    let expected = format!("http://127.0.0.1:{port}");
    text.lines()
        .find_map(|line| {
            let mut fields = line.trim().strip_prefix("\"uri\"")?.split('"');
            fields.nth(1)
        })
        .is_some_and(|uri| uri.trim_end_matches('/') == expected)
}

pub fn run(port: u16) -> Result<()> {
    let mut matched = false;
    for path in d2buddy_gsi::candidate_cfg_paths() {
        if !path.ancestors().nth(2).is_some_and(std::path::Path::is_dir) {
            continue;
        }
        match fs::read_to_string(&path) {
            Ok(text) => {
                let ok = uri_matches(&text, port);
                matched |= ok;
                println!(
                    "{}  URI {}",
                    path.display(),
                    if ok { "匹配" } else { "缺失或不匹配" }
                );
            }
            Err(e) => println!("{}  {e}", path.display()),
        }
    }
    let mut flags = Vec::new();
    for root in d2buddy_gsi::steam_root_candidates() {
        for user in fs::read_dir(root.join("userdata"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(text) = fs::read_to_string(user.path().join("config/localconfig.vdf")) {
                flags.extend(launch_flag(&text));
            }
        }
    }
    println!(
        "Steam 启动项 -gamestateintegration（所有可识别账户） {}",
        match flags.as_slice() {
            [] => "未知",
            _ if flags.iter().all(|x| *x) => "已设置",
            _ if flags.contains(&true) => "部分已设置",
            _ => "未设置",
        }
    );
    let running = dota_running();
    println!(
        "Dota 2 进程 {}",
        match running {
            Some(true) => "运行中",
            Some(false) => "未发现",
            None => "未知",
        }
    );
    let addr = ([127, 0, 0, 1], port).into();
    let listening = TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok();
    println!(
        "{addr} TCP {}（未验证服务身份或实际推送）",
        if listening {
            "可连接"
        } else {
            "不可连接"
        }
    );
    ensure!(
        matched,
        "未找到指向 http://{addr} 的 D2Buddy cfg，请核对 --print-gsi-cfg"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_port() {
        let cfg = d2buddy_gsi::cfg_content(4000);
        assert!(uri_matches(&cfg, 4000));
        assert!(!uri_matches(&cfg, 400));
    }
    #[test]
    fn check_app_scope() {
        let flag = r#""LaunchOptions" "-novid -gamestateintegration""#;
        let other = format!("\"123\"\n{{\n{flag}\n}}");
        assert_eq!(launch_flag(&other), None);
        let text = format!("{other}\n\"570\"\n{{\n\"cloud\"\n{{\n{flag}\n}}\n{flag}\n}}");
        assert_eq!(launch_flag(&text), Some(true));
        assert_eq!(
            launch_flag(&text.replace("integration", "integrationX")),
            Some(false)
        );
    }
}

pub(super) fn dota_running() -> Option<bool> {
    running(&["dota2", "dota2_osx", "dota2.exe"])
}

pub(super) fn steam_idle() -> bool {
    running(&[
        "steam",
        "steam_osx",
        "steam.exe",
        "dota2",
        "dota2_osx",
        "dota2.exe",
    ]) == Some(false)
}

fn running(names: &[&str]) -> Option<bool> {
    let process = if cfg!(windows) {
        let mut tasklist = Command::new("tasklist");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            tasklist.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        tasklist.args(["/FO", "CSV", "/NH"]).output()
    } else {
        Command::new("ps").args(["-A", "-o", "comm="]).output()
    };
    process
        .ok()
        .filter(|p| p.status.success() && !p.stdout.is_empty())
        .map(|p| {
            String::from_utf8_lossy(&p.stdout).lines().any(|line| {
                let name = if cfg!(windows) {
                    line.split('"').nth(1).unwrap_or_default()
                } else {
                    line.trim().rsplit('/').next().unwrap_or_default()
                };
                names.iter().any(|n| name.eq_ignore_ascii_case(n))
            })
        })
}
