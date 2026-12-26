# 开发者环境与联调


```bash
# 1) 无 Dota 环境冒烟测试：回放合成 GSI 帧，验证全链路
cargo run -p d2buddy-app -- --demo

# 2) 工作区测试（解析、差分、冷却、白名单、配置、HTTP 模拟接口、截图回放）
cargo test --workspace

# 3) 同步本地英雄、技能与物品资料（OpenDota 社区维护的 dotaconstants）
python3 scripts/sync_meta.py            # 联网拉取并生成；--from-dir DIR 离线生成；--check 只校验一致性

# 4) 接真实 Dota 2：启动监听并把 cfg 装进游戏配置目录
cargo run -p d2buddy-app -- --print-gsi-cfg    # 先看 cfg 内容
cargo run -p d2buddy-app -- --install-gsi-cfg  # 自动写入探测到的 Dota cfg 目录
cargo run -p d2buddy-app -- --check-gsi  # 检查 cfg、Steam 启动项、游戏进程与本机 TCP 连接。仅 cfg 地址不匹配或缺失会导致自检失败。
# 生成、安装、自检和监听均优先使用 --port，其次读取配置文件的 gsi_port。
# 在 Steam 的 Dota 2 属性中给启动选项追加 -gamestateintegration，重启游戏
cargo run -p d2buddy-app -- --verbose-snapshots
```

可选参数：`--config PATH`（默认自动找 `config.toml`，其次 `config.example.toml`）、
`--meta PATH`、`--port N`、`--verbose-snapshots`（逐帧打印局势摘要）。

也可以手动安装：把 [`examples/gamestate_integration_d2buddy.cfg`](../examples/gamestate_integration_d2buddy.cfg)
拷到 Dota 2 的 `game/dota/cfg/gamestate_integration/` 子目录，保留文件名。启动选项同上。
旧版配置缺少 `data`，请重新生成。自定义端口时，安装和运行都要传相同的 `--port N`。
详见[本地人机局验证记录](./bot-smoke-test.md)。

# 桌面命令与发布流程

```bash
# 查看连接状态清单 / 不依赖 Python 生成成长看板 / 导出脱敏诊断包
cargo run -p d2buddy-app -- --desktop-status
cargo run -p d2buddy-app -- --dashboard --open
cargo run -p d2buddy-app -- --export-diagnostics
cargo run -p d2buddy-app -- --version
cargo run -p d2buddy-app -- --check-update
cargo run -p d2buddy-app -- --download-update   # 发现新版本时下载到 Downloads 并校验 SHA-256

# 桌面设置（保存在用户数据目录 settings.toml；桌面模式用 D2BUDDY_DESKTOP=1 加载）
cargo run -p d2buddy-app -- --settings-get
cargo run -p d2buddy-app -- --settings-set coach_mode=detailed --settings-set stats_bracket=6
D2BUDDY_DESKTOP=1 cargo run -p d2buddy-app -- --voice-models-remove

# 可选：下载本地语音模型（约 500 MB，可断点续传、预检磁盘、SHA-256 校验）
cargo run -p d2buddy-app --features voice-local -- --voice-setup
cargo run -p d2buddy-app --features voice-local -- --desktop-voice
```

- 桌面窗口设置 `D2BUDDY_DESKTOP=1` 时，默认把 `practice.toml`、`growth-dashboard.html`、`quality.json`、`d2buddy.log` 与可选语音模型存入用户数据目录；可用 `D2BUDDY_DATA_DIR` 覆盖，便于测试。
- 发布：更新 `Cargo.toml` 的 workspace 版本并提交，推送 `v*` 标签即可触发 `.github/workflows/release.yml`，自动构建 Windows/macOS 包含语音能力的桌面包并上传到对应 GitHub Release，同时生成 `SHA256SUMS.txt` 供应用内更新校验。带 `-` 的标签（如 `v0.4.0-beta.1`）自动标记为预发布。桌面版「检查更新」实际调用 `--download-update`；`--check-update` 只查询不下载。
- `--voice-setup` 和“语音教练”首次下载模型时需要联网；选择唤醒词模式时额外下载对应语言的唤醒词模型。下载完成后语音识别、问答与合成均在本机完成。桌面包本身不包含模型。
- 本地诊断包默认写到用户数据目录的 `d2buddy-diagnostics-<时间戳>.txt`，只包含版本、不含密钥的配置摘要、连接状态枚举、训练记录数和本地计数，可手动附带发送。
