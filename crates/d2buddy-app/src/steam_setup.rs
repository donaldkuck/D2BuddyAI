//! Edit only the direct LaunchOptions value under Steam/apps/570.
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const FLAG: &str = "-gamestateintegration";
const SCOPE: &[&str] = &[
    "userlocalconfigstore",
    "software",
    "valve",
    "steam",
    "apps",
    "570",
];

fn edit(text: &str) -> Result<Option<String>> {
    let mut stack = Vec::<String>::new();
    let mut key = None;
    let mut close = None;
    let mut option = None;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_start_matches('\u{feff}').trim();
        let start = offset;
        offset += raw.len();
        match line {
            "" => continue,
            "{" => stack.push(key.take().context("无法识别 Steam 配置结构")?),
            "}" => {
                ensure!(key.is_none(), "Steam 配置不完整");
                if stack == SCOPE {
                    ensure!(close.is_none(), "存在多个 Dota 2 配置");
                    close = Some((start, &raw[..raw.len() - raw.trim_start().len()]));
                }
                stack.pop().context("Steam 配置不完整")?;
            }
            _ if line.starts_with("//") => continue,
            _ => {
                ensure!(key.is_none(), "无法识别 Steam 配置");
                let (name, rest) = line
                    .strip_prefix('"')
                    .and_then(|s| s.split_once('"'))
                    .context("无法识别 Steam 配置行")?;
                let value = rest.trim();
                if value.is_empty() {
                    key = Some(name.to_ascii_lowercase());
                } else if stack == SCOPE && name.eq_ignore_ascii_case("LaunchOptions") {
                    ensure!(option.is_none(), "存在重复启动选项");
                    let args = value
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .context("无法识别启动选项")?;
                    ensure!(
                        !args.replace(r#"\""#, "").contains('"'),
                        "启动选项格式不明确"
                    );
                    option = Some((start + raw.rfind('"').unwrap(), args));
                }
            }
        }
    }
    ensure!(stack.is_empty() && key.is_none(), "Steam 配置不完整");
    let (at, indent) = close.context("未找到游戏记录，请先运行一次 Dota 2")?;
    let mut next = text.to_owned();
    if let Some((end, args)) = option {
        if args.split_whitespace().any(|s| s == FLAG) {
            return Ok(None);
        }
        next.insert_str(
            end,
            &format!("{}{FLAG}", if args.is_empty() { "" } else { " " }),
        );
    } else {
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        next.insert_str(
            at,
            &format!("{indent}\t\"LaunchOptions\"\t\t\"{FLAG}\"{newline}"),
        );
    }
    Ok(Some(next))
}

fn save_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn update(path: &Path, idle: impl Fn() -> bool) -> Result<()> {
    ensure!(path.symlink_metadata()?.is_file(), "无法安全修改该配置");
    let old = fs::read_to_string(path)?;
    let Some(next) = edit(&old)? else {
        println!("Steam 启动选项已设置，无需修改。");
        return Ok(());
    };
    ensure!(idle(), "请完全退出 Dota 2 和 Steam，再点「一键配置」");
    ensure!(edit(&next)?.is_none(), "启动选项校验失败");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let backup = path.with_extension(format!("vdf.d2buddy-{stamp}.bak"));
    let tmp = path.with_extension(format!("vdf.d2buddy-{stamp}.tmp"));
    save_new(&backup, old.as_bytes())?;
    println!("原配置已备份到 {}", backup.display());
    save_new(&tmp, next.as_bytes())?;
    let result = (|| -> Result<()> {
        ensure!(
            idle() && fs::read(path)? == old.as_bytes(),
            "Steam 正在运行或配置已变化，请退出后重试"
        );
        fs::rename(&tmp, path)?;
        ensure!(
            fs::read(path)? == next.as_bytes(),
            "配置校验失败，请检查备份"
        );
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    println!("Steam 启动选项已设置。重新打开 Steam 和游戏即可。");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SteamAccount {
    id: String,
    persona: String,
    account: String,
    most_recent: bool,
    timestamp: u64,
}

#[derive(Debug, Clone)]
pub(super) struct AccountCandidate {
    pub(super) id: String,
    pub(super) file: PathBuf,
    login: Option<SteamAccount>,
}

impl AccountCandidate {
    pub(super) fn label(&self) -> String {
        self.login.as_ref().map_or_else(
            || {
                format!(
                    "Steam 账号（尾号 {}）",
                    &self.id[self.id.len().saturating_sub(4)..]
                )
            },
            |a| {
                if !a.persona.is_empty() {
                    a.persona.clone()
                } else if !a.account.is_empty() {
                    a.account.clone()
                } else {
                    format!(
                        "Steam 账号（尾号 {}）",
                        &a.id[a.id.len().saturating_sub(4)..]
                    )
                }
            },
        )
    }
}

enum VdfToken {
    Text(String),
    Open,
    Close,
}

fn vdf_tokens(text: &str) -> Vec<VdfToken> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(&next) = chars.peek() {
                                if next == '"' || next == '\\' {
                                    s.push(next);
                                    chars.next();
                                } else {
                                    s.push('\\');
                                }
                            } else {
                                s.push('\\');
                            }
                        }
                        '"' => break,
                        _ => s.push(c),
                    }
                }
                out.push(VdfToken::Text(s));
            }
            '{' => out.push(VdfToken::Open),
            '}' => out.push(VdfToken::Close),
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

enum VdfValue {
    Text(String),
    Object(Vec<(String, VdfValue)>),
}

fn vdf_object(
    tokens: &[VdfToken],
    pos: &mut usize,
    closing: bool,
) -> Option<Vec<(String, VdfValue)>> {
    let mut out = Vec::new();
    loop {
        if *pos >= tokens.len() {
            return (!closing).then_some(out);
        }
        if closing && matches!(tokens[*pos], VdfToken::Close) {
            *pos += 1;
            return Some(out);
        }
        let VdfToken::Text(key) = &tokens[*pos] else {
            return None;
        };
        *pos += 1;
        match tokens.get(*pos)? {
            VdfToken::Text(value) => {
                *pos += 1;
                out.push((key.clone(), VdfValue::Text(value.clone())));
            }
            VdfToken::Open => {
                *pos += 1;
                out.push((
                    key.clone(),
                    VdfValue::Object(vdf_object(tokens, pos, true)?),
                ));
            }
            VdfToken::Close => return None,
        }
    }
}

fn field<'a>(fields: &'a [(String, VdfValue)], name: &str) -> Option<&'a str> {
    fields.iter().find_map(|(key, value)| match value {
        VdfValue::Text(v) if key.eq_ignore_ascii_case(name) => Some(v.as_str()),
        _ => None,
    })
}

fn parse_loginusers(text: &str) -> Vec<SteamAccount> {
    let tokens = vdf_tokens(text);
    let mut pos = 0;
    let Some(root) = vdf_object(&tokens, &mut pos, false) else {
        return Vec::new();
    };
    let Some((_, VdfValue::Object(users))) = root.iter().find(|(key, value)| {
        key.eq_ignore_ascii_case("users") && matches!(value, VdfValue::Object(_))
    }) else {
        return Vec::new();
    };
    users
        .iter()
        .filter_map(|(id, value)| {
            let VdfValue::Object(fields) = value else {
                return None;
            };
            let flag = |name| {
                field(fields, name).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            };
            Some(SteamAccount {
                id: id.clone(),
                persona: field(fields, "PersonaName")
                    .or_else(|| field(fields, "#PersonaName"))
                    .unwrap_or_default()
                    .to_string(),
                account: field(fields, "AccountName").unwrap_or_default().to_string(),
                most_recent: flag("MostRecent") || flag("AutoLogin"),
                timestamp: field(fields, "Timestamp")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
            })
        })
        .collect()
}

fn matches_account_folder(login_id: &str, folder: &str) -> bool {
    if login_id == folder {
        return true;
    }
    login_id
        .parse::<u64>()
        .ok()
        .and_then(|id| id.checked_sub(76_561_197_960_265_728))
        .is_some_and(|account_id| account_id.to_string() == folder)
}

/// 列出所有能找到 localconfig.vdf 的 Steam 账号，并带上 loginusers.vdf 的身份信息。
pub(super) fn account_candidates() -> Vec<AccountCandidate> {
    let mut out: Vec<AccountCandidate> = Vec::new();
    for root in d2buddy_gsi::steam_root_candidates() {
        let root = root.canonicalize().unwrap_or(root);
        let logins = fs::read_to_string(root.join("config/loginusers.vdf"))
            .map(|text| parse_loginusers(&text))
            .unwrap_or_default();
        for entry in fs::read_dir(root.join("userdata"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.parse::<u64>().is_err() {
                continue;
            }
            let file = entry.path().join("config/localconfig.vdf");
            if !file.is_file() || out.iter().any(|c| c.file == file) {
                continue;
            }
            out.push(AccountCandidate {
                login: logins
                    .iter()
                    .find(|a| matches_account_folder(&a.id, &id))
                    .cloned(),
                id,
                file,
            });
        }
    }
    out
}

fn active_index(candidates: &[AccountCandidate]) -> Option<usize> {
    if candidates.len() == 1 {
        return Some(0);
    }
    let active: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.login.as_ref().is_some_and(|a| a.most_recent))
        .map(|(i, _)| i)
        .collect();
    if active.is_empty() {
        return None;
    }
    let best = active
        .iter()
        .copied()
        .max_by_key(|&i| candidates[i].login.as_ref().map_or(0, |a| a.timestamp))?;
    let timestamp = candidates[best].login.as_ref().map_or(0, |a| a.timestamp);
    let tied = active
        .iter()
        .filter(|&&i| candidates[i].login.as_ref().map_or(0, |a| a.timestamp) == timestamp)
        .count();
    (tied == 1).then_some(best)
}

pub(super) fn selected_account() -> Option<AccountCandidate> {
    let candidates = account_candidates();
    active_index(&candidates).map(|i| candidates[i].clone())
}

#[cfg(windows)]
fn confirm_account(candidates: &[AccountCandidate]) -> Result<usize> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(owner: isize, text: *const u16, title: *const u16, flags: u32) -> i32;
    }
    let title: Vec<u16> = "D2Buddy · 选择 Steam 账号\0".encode_utf16().collect();
    for (i, candidate) in candidates.iter().enumerate() {
        let prompt = format!(
            "账号 {}/{}    {}\nuserdata 目录编号：{}\n{}\n\n为此账号添加 Dota 2 启动选项吗？\n选「否」跳过此账号，选「取消」停止配置。\0",
            i + 1, candidates.len(), candidate.label().replace(char::is_control, " "), candidate.id,
            candidate.file.display()
        );
        let text: Vec<u16> = prompt.encode_utf16().collect();
        // SAFETY: both UTF-16 buffers are NUL terminated and live until the dialog closes.
        // MB_YESNOCANCEL | MB_ICONQUESTION | MB_DEFBUTTON3 | MB_SETFOREGROUND
        match unsafe { MessageBoxW(0, text.as_ptr(), title.as_ptr(), 0x10223) } {
            6 => return Ok(i),
            7 => continue,
            0 => return Err(std::io::Error::last_os_error().into()),
            _ => break,
        }
    }
    bail!("未选择账号，未修改 Steam 启动选项")
}

pub(super) fn configure() -> Result<()> {
    let candidates = account_candidates();
    ensure!(
        !candidates.is_empty(),
        "未找到 Steam 账号配置，请先启动一次 Steam 和 Dota 2 后再试"
    );
    let selected = active_index(&candidates);
    #[cfg(windows)]
    let selected = match selected {
        None if std::env::var("D2BUDDY_ACCOUNT_DIALOG").as_deref() == Ok("1") => {
            Some(confirm_account(&candidates)?)
        }
        other => other,
    };
    let Some(index) = selected else {
        bail!(
            "检测到 {} 个 Steam 账号，但无法确定当前账号。请先启动一次 Steam 并完全退出后重试；仍不行请用「复制启动选项」手动设置",
            candidates.len()
        );
    };
    let chosen = &candidates[index];
    println!("当前 Steam 账号：{}", chosen.label());
    update(&chosen.file, super::gsi_check::steam_idle)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keep_other_apps_and_exact_arguments() {
        let text=String::from("\"UserLocalConfigStore\"\n{\n\"Software\"\n{\n\"Valve\"\n{\n\"Steam\"\n{\n\"apps\"\n{\n\"123\"\n{\n\"LaunchOptions\" \"-novid\"\n}\n\"570\"\n{\n}\n}\n}\n}\n}\n}\n").replace("\n","\r\n");
        let added = edit(&text).unwrap().unwrap();
        assert!(added.contains("\r\n\t\"LaunchOptions\"\t\t\"-gamestateintegration\"\r\n"));
        assert!(edit(&added).unwrap().is_none());
        let previous = added.replace(FLAG, "-console -novid");
        let path = std::env::temp_dir().join(format!("d2-setup-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let file = path.join("localconfig.vdf");
        fs::write(&file, &previous).unwrap();
        assert!(update(&file, || false).is_err());
        assert_eq!(fs::read_dir(&path).unwrap().count(), 1);
        update(&file, || true).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            added.replace(FLAG, &format!("-console -novid {FLAG}"))
        );
        update(&file, || false).unwrap();
        let backup = fs::read_dir(&path)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p != &file)
            .unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), previous);
        assert!(edit(&text.replace("apps", "other")).is_err());
        fs::remove_dir_all(path).unwrap();
    }

    fn candidate(id: &str, login: Option<SteamAccount>) -> AccountCandidate {
        AccountCandidate {
            id: id.into(),
            file: PathBuf::from(format!("/tmp/{id}/localconfig.vdf")),
            login,
        }
    }

    #[test]
    fn selects_most_recent_steam_account() {
        let parsed = parse_loginusers(
            r#"
            "users"
            {
                "76561198000000001"
                {
                    "AccountName" "old"
                    "PersonaName" "Old \"Main\""
                    "MostRecent" "0"
                    "Timestamp" "100"
                }
                "76561198000000002"
                {
                    "AccountName" "alt"
                    "PersonaName" "Alt"
                    "MostRecent" "1"
                    "Timestamp" "200"
                }
            }
            "#,
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].persona, "Old \"Main\"");
        let list = vec![
            candidate("76561198000000001", Some(parsed[0].clone())),
            candidate("76561198000000002", Some(parsed[1].clone())),
        ];
        assert_eq!(active_index(&list), Some(1));
        let tied = vec![
            candidate(
                "1",
                Some(SteamAccount {
                    id: "1".into(),
                    most_recent: true,
                    timestamp: 5,
                    persona: String::new(),
                    account: String::new(),
                }),
            ),
            candidate(
                "2",
                Some(SteamAccount {
                    id: "2".into(),
                    most_recent: true,
                    timestamp: 5,
                    persona: String::new(),
                    account: String::new(),
                }),
            ),
        ];
        assert_eq!(active_index(&tied), None);
        assert_eq!(active_index(&list[..1]), Some(0));
        assert!(matches_account_folder("76561197960265729", "1"));
        assert!(!matches_account_folder("not-a-steamid", "123"));
    }
}
