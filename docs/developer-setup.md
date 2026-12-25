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
