# D2Buddy AI

跨平台（Windows / macOS / Linux）Dota 2 AI 决策伴侣。当前为 **Phase 1** 实现：
GSI 数据采集 → 状态差分 → 防刷屏触发 → 最新版本知识库摘要 → 文本教练输出。

设计文档见 [`d2buddy_ai.md`](./d2buddy_ai.md)。合规边界：仅被动接收官方
GSI 接口推送，不注入游戏进程、不读内存、不自动操作键鼠。

## 快速开始

```bash
# 1) 无 Dota 环境冒烟测试：回放合成 GSI 帧，验证全链路
cargo run -p d2buddy-app -- --demo

# 2) 单元测试（28 个：解析/差分/冷却/白名单/配置/HTTP LLM 对拍假服务器）
cargo test --workspace

# 3) 同步最新版本知识库（dotaconstants 官方常量 -> data/meta_current.json，含全部英雄属性/技能与装备明细）
python3 scripts/sync_meta.py            # 联网拉取并生成；--from-dir DIR 离线生成；--check 只校验一致性

# 4) 接真实 Dota 2：启动监听并把 cfg 装进游戏配置目录
cargo run -p d2buddy-app -- --print-gsi-cfg    # 先看 cfg 内容
cargo run -p d2buddy-app -- --install-gsi-cfg  # 自动写入探测到的 Dota cfg 目录
cargo run -p d2buddy-app                       # 重启 Dota 2 后开始接收推送
```

可选参数：`--config PATH`（默认自动找 `config.toml`，其次 `config.example.toml`）、
`--meta PATH`、`--port N`、`--verbose-snapshots`（逐帧打印局势摘要）。

也可以手动安装：把 [`examples/gamestate_integration_d2buddy.cfg`](./examples/gamestate_integration_d2buddy.cfg)
拷到 Dota 2 的 `game/dota/cfg/` 目录下（文件名保持不变），重启游戏即可。

## 接入真实文本 LLM（OpenAI 兼容接口）

已实现 `HttpLlm`：POST `{base_url}/chat/completions`，支持非流式与 SSE 流式
（界面逐字打印，语音流水线可直接拿增量）。换供应商只改 `config.toml` 的 `[llm]`：

```bash
export DEEPSEEK_API_KEY=sk-xxxx      # Key 只放环境变量，不要写进配置文件
```

```toml
[llm]
provider = "http"
base_url = "https://api.deepseek.com"   # OpenAI: https://api.openai.com/v1；Ollama: http://127.0.0.1:11434/v1
model = "deepseek-chat"
api_key_env = "DEEPSEEK_API_KEY"        # 本地 Ollama 留空 "" = 免鉴权
timeout_secs = 60
```

环境变量缺失/配置不可用时程序会打印警告并回退到 Mock，不会静默失败；
连接级失败自动重试一次。完整字段说明见 [`config.example.toml`](./config.example.toml)。
注意：`config.toml` 程序会自动优先于 `config.example.toml` 加载（且已被 `.gitignore` 排除）。

## 工程结构

| Crate | 职责 | Phase 1 状态 |
| :--- | :--- | :--- |
| `d2buddy-gsi` | axum 本地 HTTP 接收官方 GSI 推送；cfg 生成/安装探测 | ✅ 已实现（字段按公开规范，真实样本待复核） |
| `d2buddy-meta` | `meta_current.json` 全量加载、内存查询、装备白名单校验；schema v2 含装备明细（价格/组件/属性行/技能说明）、英雄基础属性与技能（冷却/耗蓝/说明），由 `sync_meta.py` 从 dotaconstants 生成并保留手工策展字段；动态统计层（胜率/分段胜率/时长胜率/同段位中位水平/对抗矩阵/同队组合）由 `sync_stats.py` 从 OpenDota API 生成并合并进同一文件 | ✅ 已实现（128 英雄/214 装备/9406 条对抗/212 组合） |
| `d2buddy-core` | 快照差分（`GameEvent`）、分组冷却+全局间隔过滤、局势摘要压缩 | ✅ 已实现（含单测） |
| `d2buddy-llm` | 文本 LLM trait（整段+chat 双消息+流式）、带白名单约束的 Prompt、OpenAI 兼容 HTTP 实现、Mock/未配置实现 | ✅ 已实现（DeepSeek 真实 Key 端到端验证通过，见下） |
| `d2buddy-voice` | 全双工语音配置契约（三种触发模式）+ 本地离线管线（feature `local`：Silero VAD / SenseVoice ASR / Melo+Kokoro TTS / cpal I/O） | ✅ 离线 POC 已跑通（见下「本地离线语音 POC」）；唤醒词/回声消除未做 |
| `d2buddy-vision` | 局部截屏感知配置契约 | 🗂 配置已落定，实现 Phase 3 |
| `d2buddy-app` | 主程序：GSI → core → LLM 文本输出；`--demo` 回放模式 | ✅ 控制台版；GUI Phase 2 |

## Phase 1 已完成 vs 未完成

已完成并验证：

- Cargo Workspace 七 crate 骨架可编译，全部单测通过。
- GSI HTTP 监听实测：curl 模拟两帧推送能正确识别升级事件并输出教练文本
  （首帧只建基准，后续帧才差分）。
- 事件表核心规则落地：BP 选人变更无冷却、对线同类冷却 90s、
  阵亡冷却 120s、全局最小间隔 25s；比赛结束帧只出一条赛后复盘。
- 装备名归一化：GSI 的 `item_bfury` 自动转为白名单中的 `bfury`，
  且核心装备成型会标记 `★核心装备成型`。
- 文本 LLM 已接真实实现：`HttpLlm`（OpenAI 兼容 `/chat/completions`，
  system/user 双消息、白名单约束、SSE 流式输出、连接失败重试一次、
  Key 只从环境变量读）。已先用本地假 LLM 服务器做端到端验证，
  并于 2026-12-11 用 DeepSeek 真实 Key 跑通完整 demo：9 个事件全部
  流式返回合理的教练建议（含正确引用补丁变更与核心出装节奏）。
  工作区根目录的 `config.toml` 已配好 DeepSeek（Key 从环境变量注入，
  文件本身不含 Key 且已被 gitignore），启动前执行
  `export DEEPSEEK_API_KEY="$(cat ~/deepseek.key)"` 即可。
- 动态统计同步已完成：`python3 scripts/sync_stats.py` 从 OpenDota 拉取 heroStats/
  benchmarks/durations/matchups 与 Explorer 同队组合聚合，合并进
  `meta_current.json`（128 英雄胜率与中位水平、9406 条有向对抗≥30 场、
  212 组同队组合≥20 场，原始响应缓存在 `scripts/.cache_stats/` 可续跑）。
  Prompt 已注入总体胜率、时长胜率、金钱/伤害中位和数据上最难打的对手。
  分路/出装/克制补充：`sync_stats.py` 另拉 Explorer lane_role 聚合（90 名英雄
  有 ≥30 场分路样本，如斧王劣单路 129 场）和 per-hero itemPopularity 分阶段
  热度（127 名）；技能条目新增伤害类型（物理/魔法/纯粹），`MetaStore::counter_hints`
  按敌方伤害构成归纳威胁标签（高法伤/高物理/含纯伤/位移先手/召唤幻象）并
  从装备属性库匹配克制装备，注入“敌方威胁与克制提示”（敌方真实出装在迷雾中
  不可见，按其热门出装作先验）。GSI 侧者的敌方阵容由 GameContext 保留最近草稿跨对局使用。
  注意 matchups/synergies 来自解析比赛子集，样本数十场量级、仅供方向参考；
  总体胜率是混合段位口径，可用配置 `stats_bracket`（1~8）切到玩家段位分段胜率；
  BP 打分对抗/组合已做小样本平滑（先验 50%、K=20），prompt 要求引用统计时带场次、
  不得表述为必然结论。
- 游戏模式口径已拆分：Turbo 用 heroStats 的 Turbo 专属胜率（与常规局可差 ±6 个百分点，
  如钢背兽 Turbo 56.5% vs 常规 50.0%），BP 打分与局内统计展示同步切换；
  Turbo 对抗/组合矩阵无可靠样本（解析库 Turbo 为 0 场），沿用常规矩阵并降权为弱参考。
  全选/Turbo 允许镜像选人（不排除敌方已选），排位/队长模式互斥。模式来源优先级：
  `--game-mode` / 配置 `game_mode` > GSI 推送值 > 默认排位。

## 本地离线语音 POC（feature `voice-local`，2026-12-11 实测）

全部本地推理，不调云端语音接口。模型用 `bash scripts/download_local_models.sh`
拉到 `models/`（约 950 MB，已 gitignore）：SenseVoice int8（242 MB）、
Kokoro float（419 MB，默认；int8 版实测慢 3.5 倍已弃用）、MeloTTS（196 MB）、Piper 中文（79 MB）、中英 KWS 模型（36+19 MB）、Silero VAD（0.6 MB）、
sherpa-onnx 静态库归档（22 MB，构建时需要，见下）。
Piper 后端运行时还需系统 `espeak-ng` 做中文音素化（macOS：`brew install espeak-ng`）。

```bash
bash scripts/download_local_models.sh
export SHERPA_ONNX_ARCHIVE_DIR="$PWD/models/_archive"   # 构建脚本自下载在 SOCKS 代理环境会失败，预下载后指过去
export DEEPSEEK_API_KEY="$(cat ~/deepseek.key)"          # 仅 --voice-chat/--voice-mic 需要
cargo build --release -p d2buddy-app --features voice-local

./target/release/d2buddy-ai --voice-tts "敌法师前期先出狂战。"        # 离线合成
./target/release/d2buddy-ai --voice-asr some.wav                      # 离线转写（含 VAD 分句）
./target/release/d2buddy-ai --voice-chat question.wav --output-wav answer.wav
./target/release/d2buddy-ai --voice-mic --voice-mic-seconds 6         # 定长录音一轮对话（需终端麦克风权限，见下）
./target/release/d2buddy-ai --voice-listen                            # 连续聆听：VAD 分句提问，播放中开口打断（需耳机）
./target/release/d2buddy-ai --voice-listen --with-gsi                 # + 对局事件主动语音提醒（升级/核心装/阵亡/赛后）
# 唤醒词模式：把 config 的 voice.trigger_mode 改为 "wake_word"（默认词「小布丁」，窗口 18s）；离线验证: --voice-kws-test FILE.wav
# TTS 后端自动选择：要播放时 Piper@0.8（快+咬字准）；只存文件时 Kokoro@1.0（最清晰）
# 显式指定: --tts-backend kokoro|melo|piper    语速标定复测: ./d2buddy-ai --voice-bench
```

实测数据（Apple M4 Max，release 构建）：

| 环节 | 结果 |
| :--- | :--- |
| ASR（SenseVoice） | RTF 0.05，5 秒语音转写约 0.24 秒；模型自带中文样本识别正确 |
| LLM（DeepSeek 流式） | 首 token 0.4~1.1 秒，短回答约 34 token / 112 token·秒⁻¹ |
| TTS 语速标定（`--voice-bench`，6 句教练话术回转字错误率 CER） | Piper：1.0→0.250 / 0.9→0.228 / **0.8→0.215**（4.38 字/s，RTF 0.04）/ 0.7→0.244。Kokoro：1.0→0.072~0.096（3.97 字/s）/ 1.1→0.103（4.27 字/s）/ 1.2→0.134（4.64 字/s）/ 1.3→0.099（5.33 字/s），放慢到 0.9/0.8 反升。Melo：各语速 0.19~0.37 且两次运行波动大（VITS 随机噪声导致咬字不稳定，真人试听亦反馈“合成语音不清楚”），不再作默认 |
| 定版默认 | 默认 **Kokoro@1.15**（2026-12-13 真人反馈“声音清楚了、语速可再快一点”后按标定上调：约 4.4 字/s 的自然对话语速，错误率与 1.1/1.3 同档）。语速已写死，用户无需调 |
| 流式播放（已实现） | `StreamingPlayer` 独立播放线程：小句合成完即入队边播边合成下一句，`--playback-sink null` 可无声测时序；队列带 generation 打断机制（`interrupt()` 清空+作废在途块，状态机有单测）、欠载统计与预缓冲（Kokoro 流式加 2 秒预缓冲）。小句切分上限 12 字（无标点长句强制切、标点优先），提问 prompt 要求第一句不超过 12 字先给结论，压低首音延迟；破折号等装饰标点在合成前换成逗号（ Kokoro 词典 OOV）。**声道填充修复（真人试听确认）**：回调必须按帧把单声道样本复制到每个声道（`fill_channels`），逐槽位顺序填充会把信号拆成两路半速错位声道、听起来糊；合成输出另做峰值归一化到 0.85（Kokoro 原峰值仅 0.35、偏小声）。Kokoro 已改用 float 模型（RTF≈0.27，队列始终领先、断流实测≈0；int8 在 ARM 上 RTF 0.94~1.7 已弃用，双 worker 并行合成亦实测无加速故未启用）。CoreML 实验已验证不可行：共享库构建下 Kokoro 的 TopK 动态形状让 CoreML EP 直接崩溃，故已移除该通道（`D2BUDDY_TTS_PROVIDER` 仅作实验开关）。触发打断的连续麦克风聆听为下一步 |

`poc-samples/` 里有同一句话的三个后端样本（`kokoro.wav` / `melo.wav` / `piper.wav`）
和语速梯度样本（`speed-0.8/1.0/1.2.wav`，Kokoro），可直接播放对比清晰度与语速。
Piper 接入的关键坑（已解决）：sherpa-onnx v2 移除了内置 espeak 前端，必须用
系统 `espeak-ng -v cmn --ipa=3` 传参调用并去掉零宽连接符与换行——用 stdin
无结尾换行喂入会多出一段语言标记音素污染合成尾部（见 `phonemize_espeak` 注释）。

**麦克风路径已验证可达**：`--voice-mic` 的录音代码为 cpal 定长录音→16k
重采样→VAD→ASR。首次在代理环境运行时卡在 macOS 麦克风权限环节（进程
阻塞 5 分钟）；给宿主 App（Paseo）授予系统设置→隐私与安全性→麦克风
权限后，3 秒静音录音可正常完成并识别为无人声跳过。

**连续聆听模式（`--voice-listen`，已实现初版）**：常驻麦克风流在阻塞线程里
过 Silero VAD 持续分句（阈值封顶 0.5、停顿切句 0.9s 防思考停顿切半句、开口需连续检测 3 窗约 96ms 防咔哒声
误报、语句段前后补 300/150ms 留白防切字、转写后做 Dota 术语纠错如
甲推→假腿/分身府→分身斧），主循环在「聆听/回答中」两态并发：
完整语句段转写后成为问题并回答；回答播放中检测到新开口立即打断当前播报
（播放队列 generation 作废 + 编排停后续合成），被打断的整句转写后作为下一问。
已验证静音空转（15 秒心跳、无误触发）
和定长录音回归；真人开口一轮（提问→回答→开口打断→答新问题）待本机
试话验证。**唤醒词模式**（`trigger_mode="wake_word"`）：Zipformer KWS（3.3M，拼音建模；纯英文唤醒词如 `hey buddy` 经 `--wake-word` 指定时自动改用 Gigaspeech 英文包 BPE 模型，两套均已用合成音频验证命中）
命中默认词「小布丁」后进入 18 秒对话窗口（有活动自动刷新），窗口外语句不转写不响应，超时自动休眠；纯唤醒词单句只开窗不回答。已用合成音频验证两处命中、静音空转无误唤醒。**建议戴耳机**：扬声器外放时 AEC 大幅抑制自触发但仍可能误触发，
加 `--with-gsi` 后还会并行接收 GSI 事件流（经核心状态机+冷却过滤）：
关键事件触发主动提醒（回答中则排队、赛后走复盘 prompt），玩家提问自动带入当前局势摘要——已用 curl 模拟 GSI 帧验证事件→提醒→播报全链；真实对局验证待做。
无事件时另有周期性时机顾问（`PeriodicAdvisor`，游戏时钟冷却 120 秒）：折磨者首刷（15:00）/智慧神龛激活窗口提醒、每 5 分钟经济节奏检查（当前 GPM vs 同英雄中位，落后建议先刷、领先建议找节奏）；prompt 同步注入功能神符/赏金/智慧神龛/折磨者倒计时与经济对比。GSI 不含兵线状态与敌方等级/出装，该建议仍属基于自身状态的启发式，敌人动态靠迷雾外信息（后续视觉通道）补强。
 BP 阶段 draft 会被结构化解析（队伍2/3已选+禁用），`DraftChanged` 触发阵容推荐：
 按总体胜率+对敌方对抗均值+与己方组合均值+位置缺口（支持/核心位）打分出候选名单，
 prompt 约束模型只能从名单里选并引用数据；选人阶段提问也走同一推荐 prompt。已用模拟选人帧验证。
**截图感知（已接入提问链路）**：`[vision] enabled=true` 且构建带 `--features voice-vision` 时，玩家提问会先**全屏截图并裁剪到 Dota 2 窗口**（窗口外桌面内容不进分析），本地同时做两项分析并转成文字注入 prompt：小地图 3x3 网格彩色像素活动、记分板敌方装备图标模板匹配（48 件常见装备图标从 Steam CDN 缓存到 `models/item-icons/`，分数≥0.82 才报告）。截图不上传、失败自动降级；需宿主 App 的系统“屏幕录制”权限。几何参数（`minimap_roi`/`scoreboard_*`）为估计值，对局中可用 `--vision-test --vision-save cap.png` 存图校准。兵线深度/主画面敌方英雄精细识别为后续迭代。`provider="vlm"` 时改走视觉大模型（OpenAI 兼容接口，发送行为在日志中明示）：任意分辨率/UI 布局免校准，还能理解主画场景（当前可见敌方英雄、兵线位置等），代价是联网、按图计费、约 1~3 秒额外延迟与小图标误读风险；失败自动降级本地 CV。VLM 专用配置见 `config.example.toml` 的 `[vision]` 段，留空时继承 `[llm]` 配置；DeepSeek 官方接口只有 `deepseek-flash` 支持图片（`deepseek-v4-pro` 不支持），继承到文本模型名时代码会自动切到 `deepseek-flash`（已用真实 Key 实测读图通过，每图上限约 1024 tokens）。
**回声消除已实现**（Sonora 纯 Rust AEC3）：播放回调把实际播出样本同步写入回采缓冲，泵送线程取走重采样到 16k 与麦克风音频一起过 AEC 再进 VAD；合成测试（已知 120ms 延迟回声）ERLE 48dB、谐波近端语音保留约一半能量。流式播放后端若切 Piper，运行时需系统 `espeak-ng`
（`brew install espeak-ng`，正式分发时需一并打包）。

未完成（按设计文档排期）：

- Phase 2：全双工云端语音引擎选型（豆包/OpenAI Realtime/Gemini Live）与本地离线的取舍、唤醒词误报率调优、AEC 延迟估计/双讲调优、说完即答的端点检测调优、托盘/GUI。（GSI cfg 自动探测已升级为 Steam 库解析：`libraryfolders.vdf` + `appmanifest_570.acf` 精确安装目录，支持自定义 Steam 库与 `STEAM_PATH` 覆盖；三平台 CI 已配 `.github/workflows/ci.yml`，待推送远端后验证。）
- Phase 3：小地图粗粒度感知已接入提问链路（见上文截图感知）；敌方装备图标识别与兵线深度估计待真实截图校准。
- 神符/肉山窗口提醒：meta 常量已就位，时钟窗口触发待实现。

## 未决事项（Sprint 0，需先定再实现对应模块）

1. **真实 GSI 样本**：抓一局 BP+对局的原始推送替换合成样本，
   复核 `draft` 结构（当前按原始 JSON 指纹检测变更）与各字段位置。
2. ~~知识库数据源~~（已解决：odota/dotaconstants 官方常量经 `sync_meta.py` 生成，
   含英雄属性/技能/装备明细；策展字段以现有文件为 overlay 保留）；
   **剩余**：`manifest.json` 结构与客户端热更新分发地址、托管与提炼流水线。
   英雄/装备中文显示名目前仅策展条目有中文，其余为英文原名（LLM 可自行对应俗称）。
3. ~~文本 LLM 供应商~~（已解决：OpenAI 兼容 HTTP 实现，换供应商只改配置，
   见上文「接入真实文本 LLM」）；**实时语音引擎选型仍待定**（豆包全双工 /
   OpenAI Realtime / Gemini Live / 本地 sherpa 流水线），含中文 Dota 热词效果、
   延迟与单局成本，待第 4 项 POC 后决定。
4. ~~本地离线语音 POC~~（已完成：SenseVoice+Melo/Kokoro 的速度/清晰度数据见上文；
   麦克风路径待本机终端验证权限）；**剩余**：唤醒词引擎、回声消除、
   鼠标侧键全局监听跨平台可行性、流式边合成边播放与打断。
5. **事件优先级**：同一帧多个事件时当前按差分顺序取首个通过冷却的事件，
   后续可改为按重要性排序（阵亡 > 赛后 > 核心装 > 选人 > 升级）。
