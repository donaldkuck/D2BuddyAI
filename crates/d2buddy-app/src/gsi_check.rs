use anyhow::{ensure, Result};
use std::{fs, net::TcpStream, path::Path, process::Command, time::Duration};

// Steam localconfig.vdf places LaunchOptions directly inside the app block.
fn launch_flag(text: &str) -> Option<bool> {
    let mut stack = Vec::new();
    let mut key = "";
    let mut result = None;
    for line in text.lines().map(str::trim) {
        match line {
            "{" => stack.push(key),
            "}" => {
                if stack.pop() == Some("570") && result.is_none() {
                    result = Some(false);
                }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CfgState {
    Ok,
    Mismatch,
    Unreadable,
}

struct Status {
    cfg: Vec<CfgState>,
    accounts: usize,
    selected: Option<(String, Option<bool>)>,
    flags: Vec<bool>,
    steam: Option<bool>,
    dota: Option<bool>,
    listening: bool,
}

fn inspect(port: u16) -> Status {
    let cfg = d2buddy_gsi::candidate_cfg_paths()
        .into_iter()
        .filter(|p| p.ancestors().nth(2).is_some_and(Path::is_dir))
        .map(|p| match fs::read_to_string(&p) {
            Ok(text) if uri_matches(&text, port) => CfgState::Ok,
            Ok(_) => CfgState::Mismatch,
            Err(_) => CfgState::Unreadable,
        })
        .collect();
    let candidates = super::steam_setup::account_candidates();
    let accounts = candidates.len();
    let selected = super::steam_setup::selected_account().map(|a| {
        let flag = fs::read_to_string(&a.file)
            .ok()
            .and_then(|text| launch_flag(&text));
        (a.label(), flag)
    });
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
    let addr = ([127, 0, 0, 1], port).into();
    Status {
        cfg,
        accounts,
        selected,
        flags,
        steam: steam_running(),
        dota: dota_running(),
        listening: TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok(),
    }
}

/// 窗口启动和“检查连接”使用的人类可读清单。不要求所有项目已经配置。
pub fn desktop_status(port: u16, practice_count: Option<usize>) -> Result<()> {
    let s = inspect(port);
    println!("D2Buddy AI v{} · 连接状态", env!("CARGO_PKG_VERSION"));
    let cfg_ok = s.cfg.contains(&CfgState::Ok);
    let cfg_line = if cfg_ok {
        "已安装"
    } else if s.cfg.contains(&CfgState::Mismatch) {
        "已找到，但端口或地址不匹配，请重新点「一键配置」"
    } else if s.cfg.contains(&CfgState::Unreadable) {
        "存在但无法读取，请检查游戏目录权限"
    } else {
        "未安装，请点「一键配置」"
    };
    println!(
        "[{}] 游戏连接配置：{cfg_line}",
        if cfg_ok { "完成" } else { "待办" }
    );
    let (mark, flag_line) = match &s.selected {
        Some((label, Some(true))) => ("完成", format!("已设置（{label}）")),
        Some((label, Some(false))) => (
            "待办",
            format!("未设置（{label}），请退出 Steam 后点「一键配置」"),
        ),
        Some((label, None)) => (
            "待办",
            format!("{label} 缺少 Dota 2 记录，请用该账号运行一次 Dota 2"),
        ),
        None if s.accounts > 0 => (
            "待办",
            format!(
                "检测到 {} 个 Steam 账号，无法判断当前账号，请在 Steam 属性中核对 -gamestateintegration，已有则可直接启动教练",
                s.accounts
            ),
        ),
        None => (
            "待办",
            "未找到 Steam 账号配置，请先启动一次 Steam 和 Dota 2".into(),
        ),
    };
    println!("[{mark}] Steam 启动项：{flag_line}");
    let busy = s.steam == Some(true) || s.dota == Some(true);
    if busy {
        println!("[注意] Steam / Dota 2 正在运行；点「一键配置」前请先完全退出。");
    } else if s.steam == Some(false) && s.dota == Some(false) {
        println!("[完成] Steam 和 Dota 2：已退出。");
    } else {
        println!("[未知] Steam 和 Dota 2：无法确认运行状态。");
    }
    if s.listening {
        println!("[信息] 教练端口 {port}：有服务监听，教练可能正在运行。");
    } else {
        println!("[待办] 教练：未启动。连接配置就绪后点「启动教练」。");
    }
    if let Some(n) = practice_count {
        println!("[信息] 训练档案：{n} 局记录。");
    }
    let flag_ok = matches!(s.selected, Some((_, Some(true))));
    if cfg_ok && flag_ok && !busy && !s.listening {
        println!("下一步：重新打开 Steam 和 Dota 2，点击「启动教练」。进入对局后看到收到推送即连接成功。");
    } else if !cfg_ok || !flag_ok {
        println!("下一步：完全退出 Steam 和 Dota 2，然后点击「一键配置」。");
    }
    Ok(())
}

/// 诊断包只包含状态枚举和计数，不包含账号名称、SteamID 或路径。
pub(super) fn diagnostic_lines(port: u16) -> Vec<String> {
    let s = inspect(port);
    let cfg = if s.cfg.contains(&CfgState::Ok) {
        "installed"
    } else if s.cfg.contains(&CfgState::Mismatch) {
        "mismatch"
    } else if s.cfg.contains(&CfgState::Unreadable) {
        "unreadable"
    } else {
        "missing"
    };
    let selected = match s.selected.as_ref().map(|(_, flag)| flag) {
        None => "no_account",
        Some(Some(true)) => "set",
        Some(Some(false)) => "unset",
        Some(None) => "no_game_record",
    };
    vec![
        format!("gsi_cfg={cfg}"),
        format!("steam_accounts={}", s.accounts),
        format!("selected_launch_option={selected}"),
        format!(
            "launch_options_set={}/{}",
            s.flags.iter().filter(|v| **v).count(),
            s.flags.len()
        ),
        format!("steam_running={:?}", s.steam),
        format!("dota_running={:?}", s.dota),
        format!("coach_port_listening={}", s.listening),
    ]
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
        assert_eq!(
            launch_flag("\"apps\"\n{\n\"123\"\n{\n}\n\"570\"\n{\n}\n}"),
            Some(false)
        );
    }
}

pub(super) fn dota_running() -> Option<bool> {
    running(&["dota2", "dota2_osx", "dota2.exe"])
}

fn steam_running() -> Option<bool> {
    running(&["steam", "steam_osx", "steam.exe"])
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
