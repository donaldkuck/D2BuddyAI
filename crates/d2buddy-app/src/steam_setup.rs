//! Edit only the direct LaunchOptions value under Steam/apps/570.
use anyhow::{ensure, Context, Result};
use std::{fs, io::Write, path::Path};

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
    println!("启动选项已设置。重新打开 Steam 和游戏即可。");
    Ok(())
}

pub(super) fn configure() -> Result<()> {
    let mut files = Vec::new();
    for root in d2buddy_gsi::steam_root_candidates() {
        for entry in fs::read_dir(root.join("userdata")).into_iter().flatten() {
            let entry = entry?;
            if entry.file_name().to_string_lossy().parse::<u64>().is_err() {
                continue;
            }
            let path = entry.path().join("config/localconfig.vdf");
            if path.is_file() && !files.contains(&path) {
                files.push(path);
            }
        }
    }
    ensure!(
        files.len() == 1,
        "未识别到唯一 Steam 账号，请使用「复制启动选项」手动设置"
    );
    update(&files[0], super::gsi_check::steam_idle)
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
}
