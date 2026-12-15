//! d2buddy-vision: 通道 B — 局部截屏感知（增强插件，可选，Phase 3）。
//!
//! 目标（均为本地处理，只向 core 输出结构化文本，原始截图不出本机）：
//! - 小地图裁剪分析：每 3~5 秒识别敌方消失预警、兵线深度。
//! - 计分板/敌方装备识别：Tab 或选中敌方时识别关键大件（BKB、跳刀、紫苑）。
//! - 性能策略：ROI 裁剪 + 降采样 + 感知哈希去重，无变化直接跳过。
//!
//! Phase 1 状态：仅落定配置契约。识别方法（模板匹配/CV 模型）、小地图区域定位、
//! 分辨率/UI 缩放适配均待 Phase 3 前做 POC；截图库（`xcap`/`scap`）与三端
//! 屏幕录制权限引导也在那时引入，避免提前增加构建与权限负担。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisionConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 小地图采样间隔（秒）。
    #[serde(default = "default_interval_sec")]
    pub minimap_interval_sec: u32,
}

fn default_interval_sec() -> u32 {
    4
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self { enabled: false, minimap_interval_sec: default_interval_sec() }
    }
}

/// 当前构建是否开启了 vision feature（Phase 3 起才有实际捕获实现）。
pub fn feature_enabled() -> bool {
    cfg!(feature = "vision")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default() {
        let cfg = VisionConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.minimap_interval_sec, 4);
    }
}
