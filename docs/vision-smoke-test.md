# Dota 2 游戏窗口实测与单帧回放记录

2026-12-18 在 macOS 上使用发行版 `d2buddy-ai` 和 DeepSeek 官方 `deepseek-flash` 接口测试。
本机启动游戏后，在内置的 `hero_demo_main` 演示地图完成截图测试。未进入在线匹配。

## 本机演示地图

本机以 3024×1964 捕获完整游戏窗口。系统通知抢占焦点时，macOS 本地自测仍可通过窗口编号取图，
直接联网截图则在请求前停止。检查截图内容后，通过 `--vision-input` 对其中两张演示地图截图单独调用视觉模型。

| 验证项 | 结果 |
| --- | --- |
| 小地图在右下角 | 旧算法把左下角金币栏算成红色活动。加入左右角检测和颜色过滤后，5 张回放和 2 张新截图均定位到右下角。 |
| 本地速度 | 最后两次整窗捕获分别耗时 230 和 212 毫秒，分析耗时 26 和 23 毫秒，均载入 48 个图标模板。 |
| 视觉模型 | 两帧分别耗时 1.57 和 1.68 秒，均描述了小地图红绿标记。主画面没有可辨认的英雄、敌方装备或小兵交战，相应字段均返回“不确定”。 |
| 验证范围 | 演示面板没有响应生成敌人的点击。没有验证当版客户端的敌方英雄、装备识别或语音联动。 |

## 公开画面回放

使用 [Steam 商店](https://store.steampowered.com/app/570/Dota_2/) 的 10 张公开图片，沿用图中旧版界面。
本地模式在 8 张对局图中均定位到左下角小地图，在 2 张菜单图中均未报告明显活动。
下表记录视觉模型的结果。

同一组 4 张对局图（帕吉、肉山坑、小小和剑圣、潮汐猎人）优化前后各测一次，
平均分析时间从 9.75 秒降到 1.69 秒。优化包括关闭视觉请求的[思考模式](https://api-docs.deepseek.com/zh-cn/guides/thinking_mode/)、缩短回答并在原图检查红色血条。
最终 10 张图平均 1.73 秒。计时包括缩放、编码、网络请求和结果处理，不含文件读取、语音识别、建议生成或播报。网络和模型输出会波动。

| 1920×1080 原图 | 本轮结果与人工核对 | 优化前（秒） | 优化后（秒） |
| --- | --- | ---: | ---: |
| [时间结界](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_ad8eee787704745ccdecdfde3a5cd2733704898d.1920x1080.jpg?t=1796860592) | 两条红色血条上的名字被眩晕提示遮挡，敌方英雄返回“不确定” | — | 2.02 |
| [帕吉](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_7ab506679d42bfc0c0e40639887176494e0466d9.1920x1080.jpg?t=1796860592) | 赏金猎人位于左上方 | 8.81 | 1.39 |
| [风行者](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_c9118375a2400278590f29a3537769c986ef6e39.1920x1080.jpg?t=1796860592) | 未报告敌方英雄 | — | 1.86 |
| [基地集合](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_f9ebafedaf2d5cfb80ef1f74baa18eb08cad6494.1920x1080.jpg?t=1796860592) | 未把四名友军误报为敌人 | — | 1.68 |
| [肉山坑](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_27b6345f22243bd6b885cc64c5cda74e4bd9c3e8.1920x1080.jpg?t=1796860592) | 识别出肉山，未报告敌方英雄 | 10.22 | 1.45 |
| [莉娜](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_b33a65678dc71cc98df4890e22a89601ee56a918.1920x1080.jpg?t=1796860592) | 识别出冥魂大帝和小兵交战 | — | 1.85 |
| [小小和剑圣](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_d0f973ce376ca5b6c08e081cb035e86ced105fa9.1920x1080.jpg?t=1796860592) | 识别出双头龙、昆卡和小兵交战，未把剑圣报为敌人 | 8.56 | 2.20 |
| [剑圣详情页](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_1f3b5f5ccf8b159294914c3fe028128a787304b6.1920x1080.jpg?t=1796860592) | 所有字段均为“不确定” | — | 1.68 |
| [英雄列表](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_e0a92f15a6631a8186df79182d0fe28b5e37d8cb.1920x1080.jpg?t=1796860592) | 所有字段均为“不确定” | 3.82 | 1.45 |
| [潮汐猎人](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_86d675fdc73ba10462abb8f5ece7791c5047072c.1920x1080.jpg?t=1796860592) | 识别出左侧的虚空假面和右侧的卓尔游侠 | 11.41 | 1.73 |

- 表中空缺表示未测基线。新加的 5 张图包括时间结界、风行者、基地集合、莉娜和剑圣详情页。
- 10 张图都未展示明确的敌方物品栏，模型均返回“不确定”。本地模板可读取 48 个图标。仍需在物品栏可见的当前版本对局中逐格核对装备。
- 有 6 个能看到名字的敌方英雄被正确点名。血条核对只能查验位置附近的像素，无法确认名字。小地图方位描述在重复测试中有出入，不能凭这组样本推算实战准确率。

## 复跑一帧

在仓库根目录构建，使用表格中的任意一张原图。下面以小小和剑圣为例。

```bash
cargo build --locked --release -p d2buddy-app --features voice-vision
frame_dir="$(mktemp -d)"
curl -fLsS 'https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/ss_d0f973ce376ca5b6c08e081cb035e86ced105fa9.1920x1080.jpg?t=1796860592' -o "$frame_dir/frame.jpg"
./target/release/d2buddy-ai --vision-test --vision-input "$frame_dir/frame.jpg" --vision-provider local_cv
```

设置好配置指定的密钥环境变量后，可显式选择在线回放。下列命令会把这张图片发送给配置的视觉服务，可能产生费用。

```bash
./target/release/d2buddy-ai --vision-test --vision-input "$frame_dir/frame.jpg" --vision-provider vlm
```
