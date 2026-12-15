//! d2buddy-meta: 单一最新版本知识库。
//!
//! 只保留当前生效补丁的一份 `meta_current.json`，启动时全量加载进内存 HashMap，
//! 查询为微秒级。历史版本不保留，仅在英雄条目上保留 `recent_change` 一句话摘要，
//! 避免旧数据污染上下文导致 LLM 幻觉。
//!
//! Phase 1 数据来源（OpenDota 等公开统计的自动同步流水线）尚未定版，
//! 当前以 `data/meta_current.json` 示例文件手工维护；`manifest.json` 热更新
//! 协议见 README 中的 Sprint 0 决策项。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// 一份完整的最新版本知识库，对应 `meta_current.json`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaData {
    pub patch_version: String,
    /// ISO-8601 字符串，保持为 String 以免引入时间库依赖。
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub global_constants: GlobalConstants,
    /// 当前版本有效装备白名单（内部名，如 `black_king_bar`）。
    /// Prompt 强制约束 LLM 只能从白名单中推荐装备，杜绝推荐已移除装备。
    #[serde(default)]
    pub valid_items: Vec<String>,
    #[serde(default)]
    pub heroes: HashMap<String, HeroMeta>,
    /// 装备明细（内部名 -> 属性），数据源为 odota/dotaconstants 的 items.json。
    /// `valid_items` 仍是白名单真相源；此表提供价格/属性/技能说明供 prompt 引用。
    #[serde(default)]
    pub items: HashMap<String, ItemMeta>,
}

/// 单件装备的属性与说明（由 sync_meta.py 从官方常量生成，勿手改，去脚本里改）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemMeta {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub cost: Option<i64>,
    #[serde(default)]
    pub components: Vec<String>,
    /// 渲染后的属性行，如 "+50 Damage"、"+7.5 Health Regeneration"。
    #[serde(default)]
    pub attributes: Vec<String>,
    #[serde(default)]
    pub abilities: Vec<ItemAbility>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemAbility {
    /// active | passive
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
}

/// 英雄基础属性（来自 dotaconstants heroes.json 的基础值，不含装备/等级成长计算）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeroAttributes {
    #[serde(default)]
    pub primary_attr: String,
    #[serde(default)]
    pub strength_base: f64,
    #[serde(default)]
    pub agility_base: f64,
    #[serde(default)]
    pub intelligence_base: f64,
    #[serde(default)]
    pub strength_gain: f64,
    #[serde(default)]
    pub agility_gain: f64,
    #[serde(default)]
    pub intelligence_gain: f64,
    #[serde(default)]
    pub base_health: i64,
    #[serde(default)]
    pub base_mana: i64,
    #[serde(default)]
    pub base_armor: f64,
    #[serde(default)]
    pub base_attack_min: i64,
    #[serde(default)]
    pub base_attack_max: i64,
    #[serde(default)]
    pub attack_range: i64,
    #[serde(default)]
    pub move_speed: i64,
    #[serde(default)]
    pub projectile_speed: i64,
}

/// 英雄技能条目（来自 dotaconstants abilities.json）。
/// `ultimate` 为启发式标记（首级冷却 ≥50 秒），根源数据没有大招字段。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AbilityMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub ultimate: bool,
    #[serde(default)]
    pub cooldowns: Vec<String>,
    #[serde(default)]
    pub mana_costs: Vec<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalConstants {
    pub tormentor_spawn_sec: i64,
    pub bounty_rune_interval_sec: i64,
    pub wisdom_rune_interval_sec: i64,
}

impl Default for GlobalConstants {
    fn default() -> Self {
        Self {
            tormentor_spawn_sec: 900,
            bounty_rune_interval_sec: 180,
            wisdom_rune_interval_sec: 420,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeroMeta {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub primary_roles: Vec<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub win_rate: Option<f64>,
    #[serde(default)]
    pub recent_change: String,
    /// 关键道具成型时间基准（秒），如 `{"bfury_avg_sec": 870}`。
    #[serde(default)]
    pub timing_benchmarks: HashMap<String, i64>,
    #[serde(default)]
    pub item_progression: ItemProgression,
    #[serde(default)]
    pub counters: Vec<String>,
    #[serde(default)]
    pub good_against: Vec<String>,
    #[serde(default)]
    pub playstyle_notes: String,
    /// 官方基础属性（dotaconstants 生成；手工条目可为 None）。
    #[serde(default)]
    pub attributes: Option<HeroAttributes>,
    /// 技能列表（dotaconstants 生成，按游戏内顺序）。
    #[serde(default)]
    pub abilities: Vec<AbilityMeta>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemProgression {
    #[serde(default)]
    pub early: Vec<String>,
    #[serde(default)]
    pub core: Vec<String>,
    #[serde(default)]
    pub situational: Vec<String>,
}

/// 启动时加载并校验知识库，放入内存供毫秒级查询。
#[derive(Debug, Clone)]
pub struct MetaStore {
    data: MetaData,
}

impl MetaStore {
    pub fn from_data(data: MetaData) -> Self {
        Self { data }
    }

    pub fn load_from_str(text: &str) -> Result<Self> {
        let data: MetaData = serde_json::from_str(text).context("parse meta_current.json")?;
        Ok(Self::from_data(data))
    }

    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read meta file {}", path.display()))?;
        Self::load_from_str(&text)
            .with_context(|| format!("load meta file {}", path.display()))
    }

    pub fn data(&self) -> &MetaData {
        &self.data
    }

    pub fn patch_version(&self) -> &str {
        &self.data.patch_version
    }

    pub fn hero(&self, internal_name: &str) -> Option<&HeroMeta> {
        self.data.heroes.get(internal_name)
    }

    pub fn item(&self, internal_name: &str) -> Option<&ItemMeta> {
        self.data.items.get(internal_name)
    }

    /// 装备是否在当前版本白名单内（入参为已去除 `item_` 前缀的内部名）。
    pub fn is_valid_item(&self, internal_name: &str) -> bool {
        self.data.valid_items.iter().any(|i| i == internal_name)
    }

    /// 校验白名单内装备引用的英雄条目 progression 是否引用了白名单外的装备。
    /// 返回违规的英雄与装备名列表，供同步流水线/medata 维护时自查。
    pub fn check_progression_against_whitelist(&self) -> Vec<String> {
        let mut violations = Vec::new();
        for (hero, meta) in &self.data.heroes {
            let all: Vec<&String> = meta
                .item_progression
                .early
                .iter()
                .chain(&meta.item_progression.core)
                .chain(&meta.item_progression.situational)
                .collect();
            for item in all {
                if !self.is_valid_item(item) {
                    violations.push(format!("{hero}: {item} not in valid_items"));
                }
            }
        }
        violations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "patch_version": "7.42a",
      "updated_at": "2026-12-11T00:00:00Z",
      "global_constants": {
        "tormentor_spawn_sec": 900,
        "bounty_rune_interval_sec": 180,
        "wisdom_rune_interval_sec": 420
      },
      "valid_items": ["black_king_bar", "blink", "bfury", "manta"],
      "items": {
        "bfury": {"display_name": "Battle Fury", "cost": 3900, "components": ["pers"],
                  "attributes": ["+ 50 Damage", "+ 7.5 Health Regeneration"],
                  "abilities": [{"type": "passive", "title": "Cleave", "description": "60% cleave"}]}
      },
      "heroes": {
        "npc_dota_hero_antimage": {
          "display_name": "敌法师",
          "primary_roles": ["pos_1"],
          "tier": "T1",
          "win_rate": 0.524,
          "recent_change": "前期魔法护盾抗性小幅上调，对线法系劣单更稳",
          "timing_benchmarks": {"bfury_avg_sec": 870},
          "item_progression": {
            "early": ["bfury"],
            "core": ["manta", "black_king_bar"],
            "situational": ["blink"]
          },
          "counters": ["npc_dota_hero_axe"],
          "good_against": ["npc_dota_hero_medusa"],
          "playstyle_notes": "狂战成型前避免无意义参团",
          "attributes": {"primary_attr": "agi", "strength_base": 21, "agility_base": 25,
                         "base_attack_min": 29, "base_attack_max": 33, "move_speed": 315},
          "abilities": [{"name": "antimage_mana_void", "display_name": "Mana Void",
                         "ultimate": true, "cooldowns": ["100", "85", "70"],
                         "mana_costs": ["225"], "description": "damage per mana missing"}]
        }
      }
    }"#;

    #[test]
    fn loads_and_looks_up_hero() {
        let store = MetaStore::load_from_str(SAMPLE).unwrap();
        assert_eq!(store.patch_version(), "7.42a");
        let am = store.hero("npc_dota_hero_antimage").unwrap();
        assert_eq!(am.display_name, "敌法师");
        assert_eq!(am.item_progression.core, vec!["manta", "black_king_bar"]);
        let attrs = am.attributes.as_ref().unwrap();
        assert_eq!(attrs.primary_attr, "agi");
        assert_eq!(attrs.base_attack_min, 29);
        assert!(am.abilities[0].ultimate);
        assert_eq!(am.abilities[0].cooldowns, vec!["100", "85", "70"]);
        let bfury = store.item("bfury").unwrap();
        assert_eq!(bfury.cost, Some(3900));
        assert!(bfury.attributes.iter().any(|a| a.contains("Damage")));
        assert_eq!(bfury.abilities[0].title, "Cleave");
    }

    #[test]
    fn loads_workspace_meta_file() {
        // 仓库内 data/meta_current.json（sync_meta.py 生成）应能被当前 schema 加载，
        // 且包含完整英雄/装备条目（防 schema 漂移把字段吞掉）。
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/meta_current.json");
        if !path.exists() {
            return;
        }
        let store = MetaStore::load(&path).unwrap();
        assert!(store.data().heroes.len() >= 100, "heroes={}", store.data().heroes.len());
        assert!(store.data().items.len() >= 100, "items={}", store.data().items.len());
        let am = store.hero("npc_dota_hero_antimage").expect("antimage present");
        assert!(am.attributes.is_some());
        assert!(!am.abilities.is_empty());
        let bfury = store.item("bfury").expect("bfury present");
        assert!(bfury.cost.unwrap_or(0) > 0);
        assert!(store.check_progression_against_whitelist().is_empty());
    }

    #[test]
    fn whitelist_check() {
        let store = MetaStore::load_from_str(SAMPLE).unwrap();
        assert!(store.is_valid_item("bfury"));
        assert!(!store.is_valid_item("removed_item_xyz"));
        assert!(store.check_progression_against_whitelist().is_empty());
    }

    #[test]
    fn missing_file_is_error() {
        assert!(MetaStore::load("data/does_not_exist.json").is_err());
    }
}
