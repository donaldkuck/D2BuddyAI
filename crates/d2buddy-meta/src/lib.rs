//! d2buddy-meta: 单一最新版本知识库。
//!
//! 启动时加载 `meta_current.json`。sync_meta.py 同步 dotaconstants 并保留手填字段，
//! sync_stats.py 合并 OpenDota 统计。补丁标签、统计生成时间和实际样本区间是三个概念。

mod guides;
mod fights;
pub use fights::{FightStats, TradeStats};
pub use guides::{GuideBook, HeroGuide, MatchPlan, SkillLesson};
mod pro;
pub use pro::{ItemTiming, Lane, LaneProfile, LastHits, RotationStats, SkillPick};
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
    /// 动态统计（sync_stats.py 生成）：对抗矩阵，键为 `短名>短名`（从左视角胜率）。
    #[serde(default)]
    pub matchups: HashMap<String, MatchupStat>,
    /// 同队组合统计，键为排序后短名以 `+` 连接（无方向）。
    #[serde(default)]
    pub synergies: HashMap<String, MatchupStat>,
    /// 动态统计生成时间（ISO 字符串）与来源说明，静态同步时原样保留。
    #[serde(default)]
    pub stats_generated_at: Option<String>,
    #[serde(default)]
    pub stats_source: Option<String>,
}

/// 对局统计（单英雄总体，数据源 OpenDota heroStats/benchmarks/durations）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeroStats {
    /// 近期公共匹配总体胜率（0~1）。
    #[serde(default)]
    pub win_rate: Option<f64>,
    #[serde(default)]
    pub pub_pick: u64,
    #[serde(default)]
    pub pro_win_rate: Option<f64>,
    #[serde(default)]
    pub pro_pick: u64,
    /// 快速模式(Turbo)专属胜率（heroStats 的 turbo_wins/turbo_picks），
    /// 与常规局胜率可 differ 显著（节奏压缩改变英雄强度排序）。
    #[serde(default)]
    pub turbo_win_rate: Option<f64>,
    #[serde(default)]
    pub turbo_pick: u64,
    /// 分段胜率：索引 0 对应段位 1，pick 为 0 的段位记 0.0。
    #[serde(default)]
    pub bracket_win_rates: Vec<f64>,
    #[serde(default)]
    pub benchmarks: HeroBenchmarks,
    #[serde(default)]
    pub duration_win_rates: DurationWinRates,
    /// 分路分布（Explorer 按 lane_role 聚合，解析比赛子集近 90 天，>=30 场）。
    #[serde(default)]
    pub lane_stats: Vec<LaneStat>,
    /// 同英雄分阶段热门装备（OpenDota itemPopularity 的购买热度计数，
    /// 不是单件胜率；按阶段降序，prompt 侧只取前几件）。
    #[serde(default)]
    pub item_popularity: Vec<HeroItemStat>,
}

/// 胜率与口径一起传递，避免把总体出场数标成段位或 Turbo 的样本量。
#[derive(Debug)]
pub struct WinRateSample {
    pub rate: f64,
    pub label: String,
    pub picks: Option<u64>,
}

/// 单个分路的样本与胜率。lane_role：1 安全路 / 2 中路 / 3 劣单路 / 4 打野 / 5 游走。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LaneStat {
    #[serde(default)]
    pub lane_role: u8,
    #[serde(default)]
    pub games: u64,
    #[serde(default)]
    pub win_rate: f64,
}

/// 分阶段热门装备条目（stage：start/early/mid/late，games 为购买该件的场次样本）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeroItemStat {
    #[serde(default)]
    pub item: String,
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub games: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeroBenchmarks {
    #[serde(default)]
    pub gold_per_min: Option<f64>,
    #[serde(default)]
    pub xp_per_min: Option<f64>,
    #[serde(default)]
    pub hero_damage_per_min: Option<f64>,
    #[serde(default)]
    pub kills_per_min: Option<f64>,
    #[serde(default)]
    pub deaths_per_min: Option<f64>,
    #[serde(default)]
    pub assists_per_min: Option<f64>,
    #[serde(default)]
    pub last_hits_per_min: Option<f64>,
    #[serde(default)]
    pub tower_damage_per_min: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DurationWinRates {
    /// <25 分钟胜率。
    #[serde(default)]
    pub early: Option<f64>,
    /// 25–45 分钟胜率。
    #[serde(default)]
    pub mid: Option<f64>,
    /// >45 分钟胜率。
    #[serde(default)]
    pub late: Option<f64>,
}

/// 一对英雄的交锋/组合统计（matchups 为有向，synergies 为同队无向）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchupStat {
    #[serde(default)]
    pub games: u64,
    #[serde(default)]
    pub wins: u64,
    /// `wins/games` 原始胜率（0~1），小样本时 prompt 侧需结合 games 判断。
    #[serde(default)]
    pub win_rate: f64,
    /// OpenDota matchups 接口的 advantage 校准值（仅 matchups 有，synergies 为 None）。
    #[serde(default)]
    pub advantage: Option<f64>,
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
    /// 伤害类型（Magical/Physical/Pure，多个以 / 连接），用于对抗出装推断。
    #[serde(default)]
    pub damage_type: String,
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

/// 从具体技能机制整理的条件建议。按本地资料版本和技能内部名匹配。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillNotes {
    pub patch: String,
    pub tips: HashMap<String, String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_notes: Option<SkillNotes>,
    /// 官方基础属性（dotaconstants 生成；手工条目可为 None）。
    #[serde(default)]
    pub attributes: Option<HeroAttributes>,
    /// 技能列表（dotaconstants 生成，按游戏内顺序）。
    #[serde(default)]
    pub abilities: Vec<AbilityMeta>,
    /// 动态统计（sync_stats.py 生成；静态同步时保留不覆盖）。
    #[serde(default)]
    pub stats: Option<HeroStats>,
}

/// 敌方威胁档案与对抗出装提示（由技能伤害类型/关键词 + 装备属性数据归纳）。
#[derive(Debug, Clone)]
pub struct CounterHint {
    /// 敌方英雄完整内部名。
    pub enemy: String,
    /// 威胁标签（如"高法伤""位移/先手""召唤/幻象"）。
    pub tags: Vec<String>,
    /// 建议应对装备内部名（已按白名单过滤，按克制相关性排序）。
    pub suggested_items: Vec<String>,
}

/// 英雄内部名 -> 短名（去掉 npc_dota_hero_ 前缀），统计键用短名以缩短键身。
#[derive(Debug, Clone)]
pub struct BpCandidate {
    /// 完整内部名（npc_dota_hero_*）。
    pub hero: String,
    pub score: f64,
    pub reasons: Vec<String>,
}

/// 英雄内部名 -> 短名（去掉 npc_dota_hero_ 前缀），统计键用短名以缩短键身。
pub fn hero_short_name(npc_name: &str) -> &str {
    npc_name.strip_prefix("npc_dota_hero_").unwrap_or(npc_name)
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
    guides: std::sync::Arc<GuideBook>,
    lanes: HashMap<String, HashMap<Lane, LaneProfile>>,
    fights: std::sync::Arc<fights::Fights>,
    /// 用户段位偏好（1..=8：1 Herald … 7 Divine, 8 Immortal），
    /// 设置后总体胜率优先取该段胜率（该段无样本时回退总体），避免用全段混合口径误导。
    bracket: Option<u8>,
}

impl MetaStore {
    pub fn from_data(data: MetaData) -> Self {
        Self {
            data,
            guides: Default::default(),
            lanes: HashMap::new(),
            fights: Default::default(),
            bracket: None,
        }
    }

    pub fn set_bracket(&mut self, bracket: Option<u8>) {
        self.bracket = bracket.filter(|b| (1..=8).contains(b));
    }

    pub fn bracket(&self) -> Option<u8> {
        self.bracket
    }

    /// 有效胜率：段位偏好命中且该段有样本时用分段胜率，否则用总体胜率。
    pub fn win_rate_for(&self, stats: &HeroStats) -> Option<f64> {
        self.win_rate_sample(stats, false).map(|sample| sample.rate)
    }

    pub fn win_rate_sample(&self, stats: &HeroStats, turbo: bool) -> Option<WinRateSample> {
        if turbo {
            if let Some(rate) = stats.turbo_win_rate {
                return Some(WinRateSample {
                    rate,
                    label: "Turbo胜率".into(),
                    picks: (stats.turbo_pick > 0).then_some(stats.turbo_pick),
                });
            }
        } else if let Some(b) = self.bracket {
            if let Some(&rate) = stats
                .bracket_win_rates
                .get((b - 1) as usize)
                .filter(|&&v| v > 0.0)
            {
                return Some(WinRateSample {
                    rate,
                    label: format!("段位{b}胜率"),
                    picks: None, // 当前同步只保存各段胜率。
                });
            }
        }
        Some(WinRateSample {
            rate: stats.win_rate?,
            label: "总体胜率".into(),
            picks: (stats.pub_pick > 0).then_some(stats.pub_pick),
        })
    }

    pub fn load_from_str(text: &str) -> Result<Self> {
        let data: MetaData = serde_json::from_str(text).context("parse meta_current.json")?;
        Ok(Self::from_data(data))
    }

    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read meta file {}", path.display()))?;
        let mut store = Self::load_from_str(&text)
            .with_context(|| format!("load meta file {}", path.display()))?;
        let lanes = path.with_file_name("pro_lanes.json");
        let guides = path.with_file_name("hero_guides.json");
        if guides.is_file() {
            match std::fs::read(&guides)
                .map_err(anyhow::Error::from)
                .and_then(|data| GuideBook::parse(&data, &store))
            {
                Ok(book) => store.guides = std::sync::Arc::new(book),
                Err(err) => eprintln!("[meta] 跳过英雄教学 {} {err}", guides.display()),
            }
        }
        if lanes.is_file() {
            if let Err(err) = store.load_lanes(&lanes) {
                eprintln!("[meta] 跳过赛事参考 {} {err}", lanes.display());
            }
            let fights = path.with_file_name("pro_fights.json");
            if fights.is_file() {
                if let Err(err) = std::fs::read(&fights)
                    .map_err(anyhow::Error::from)
                    .and_then(|data| store.set_fights(&data))
                {
                    eprintln!("[meta] 跳过交战参考 {} {err}", fights.display());
                }
            }
            let rotations = path.with_file_name("pro_rotations.json");
            if rotations.is_file() {
                if let Err(err) = std::fs::read(&rotations)
                    .map_err(anyhow::Error::from)
                    .and_then(|data| store.set_rotations(&data))
                {
                    eprintln!("[meta] 跳过转线参考 {} {err}", rotations.display());
                }
            }
        }
        Ok(store)
    }

    pub fn data(&self) -> &MetaData {
        &self.data
    }

    pub fn guides(&self) -> &std::sync::Arc<GuideBook> {
        &self.guides
    }

    pub fn patch_version(&self) -> &str {
        &self.data.patch_version
    }

    pub fn hero(&self, internal_name: &str) -> Option<&HeroMeta> {
        self.data.heroes.get(internal_name)
    }

    pub fn hero_stats(&self, internal_name: &str) -> Option<&HeroStats> {
        self.hero(internal_name).and_then(|h| h.stats.as_ref())
    }

    /// 有向对抗统计：`hero` 对 `against` 的胜率（短名键 `a>b`）。
    pub fn matchup(&self, hero: &str, against: &str) -> Option<&MatchupStat> {
        let key = format!("{}>{}", hero_short_name(hero), hero_short_name(against));
        self.data.matchups.get(&key)
    }

    /// 同队组合统计（无向，键按短名字母序）。
    pub fn synergy(&self, a: &str, b: &str) -> Option<&MatchupStat> {
        let (x, y) = (hero_short_name(a), hero_short_name(b));
        let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
        self.data.synergies.get(&format!("{lo}+{hi}"))
    }

    /// 数据上最难打的对手（本英雄视角胜率最低的若干条，要求最少场次）。
    /// 返回 (对手完整内部名, 统计) 按胜率升序。
    pub fn weak_matchups(&self, hero: &str, min_games: u64, limit: usize) -> Vec<(String, &MatchupStat)> {
        let short = hero_short_name(hero);
        let prefix = format!("{short}>");
        let mut rows: Vec<(String, &MatchupStat)> = self
            .data
            .matchups
            .iter()
            .filter(|(k, v)| k.starts_with(&prefix) && v.games >= min_games)
            .map(|(k, v)| (format!("npc_dota_hero_{}", &k[prefix.len()..]), v))
            .collect();
        rows.sort_by(|a, b| a.1.win_rate.partial_cmp(&b.1.win_rate).unwrap_or(std::cmp::Ordering::Equal));
        rows.truncate(limit);
        rows
    }

    /// BP 候选推荐：对未被 pick/ban 的英雄按「模式胜率 + 对敌方阵容对抗均值 +
    /// 与己方阵容组合均值 + 位置缺口补位」综合打分，返回前 8 名及理由。
    /// 分数仅用于排序（非概率），理由里引用的是真实样本数据。
    /// 模式差异（mode: "turbo" | "allpick" | "ranked"/None）：
    /// - turbo：基础胜率用 Turbo 专属胜率；对抗/组合矩阵无 Turbo 样本（解析库为 0 场），
    ///   沿用常规局矩阵但权重减半仅作弱参考；与全选同理允许镜像选人。
    /// - allpick：允许镜像选人（不排除敌方已选）。
    /// - ranked/默认：双方不能同选，敌方已选一并排除。
    pub fn recommend_heroes(
        &self,
        ally: &[String],
        enemy: &[String],
        banned: &[String],
        mode: Option<&str>,
    ) -> Vec<BpCandidate> {
        let is_turbo = mode == Some("turbo");
        let mirror_allowed = matches!(mode, Some("turbo") | Some("allpick"));
        let mut unavailable: std::collections::HashSet<&str> =
            ally.iter().chain(banned.iter()).map(|s| s.as_str()).collect();
        if !mirror_allowed {
            unavailable.extend(enemy.iter().map(|s| s.as_str()));
        }
        let ally_roles: std::collections::HashSet<&str> = ally
            .iter()
            .filter_map(|n| self.hero(n))
            .flat_map(|h| h.primary_roles.iter().map(|r| r.as_str()))
            .collect();
        let lacks_support = !ally_roles.iter().any(|r| matches!(*r, "Support" | "pos_4" | "pos_5"));
        let lacks_carry = !ally_roles.iter().any(|r| matches!(*r, "Carry" | "pos_1"));

        let mut candidates: Vec<BpCandidate> = Vec::new();
        for (name, hero) in &self.data.heroes {
            if unavailable.contains(name.as_str()) {
                continue;
            }
            let mut score = 0.0f64;
            let mut reasons: Vec<String> = Vec::new();
            if let Some(sample) = hero
                .stats
                .as_ref()
                .and_then(|s| self.win_rate_sample(s, is_turbo))
            {
                score += (sample.rate - 0.5) * 40.0;
                if sample.rate >= 0.53 {
                    reasons.push(format!("{}{:.1}%", sample.label, sample.rate * 100.0));
                }
            }
            // 对抗均值（仅统计有样本的对手）+ 最佳一条作理由。
            let mut m_sum = 0.0f64;
            let mut m_count = 0usize;
            let mut best_matchup: Option<(&str, &MatchupStat)> = None;
            for e in enemy {
                if let Some(m) = self.matchup(name, e) {
                    if m.games >= 30 {
                        // 小样本平滑（先验 50% + K=20）：避免数十场样本的极端胜率主导排序。
                        let smoothed = (m.wins as f64 + 10.0) / (m.games as f64 + 20.0);
                        m_sum += smoothed - 0.5;
                        m_count += 1;
                        if best_matchup.map(|(_, b)| m.win_rate > b.win_rate).unwrap_or(true) {
                            best_matchup = Some((e.as_str(), m));
                        }
                    }
                }
            }
            if m_count > 0 {
                // Turbo 下对抗矩阵是常规局口径，权重减半只作弱参考。
                let weight = if is_turbo { 30.0 } else { 60.0 };
                score += (m_sum / m_count as f64) * weight;
            }
            if let Some((e, m)) = best_matchup {
                if m.win_rate >= 0.53 {
                    reasons.push(format!(
                        "对{}胜率{:.0}%({}场)",
                        hero_short_name(e),
                        m.win_rate * 100.0,
                        m.games
                    ));
                }
            }
            // 组合均值（与己方已选英雄同队胜率）。
            let mut s_sum = 0.0f64;
            let mut s_count = 0usize;
            let mut best_synergy: Option<(&str, &MatchupStat)> = None;
            for a in ally {
                if let Some(s) = self.synergy(name, a) {
                    if s.games >= 20 {
                        let smoothed = (s.wins as f64 + 10.0) / (s.games as f64 + 20.0);
                        s_sum += smoothed - 0.5;
                        s_count += 1;
                        if best_synergy.map(|(_, b)| s.win_rate > b.win_rate).unwrap_or(true) {
                            best_synergy = Some((a.as_str(), s));
                        }
                    }
                }
            }
            if s_count > 0 {
                score += (s_sum / s_count as f64) * 40.0;
            }
            if let Some((a, s)) = best_synergy {
                if s.win_rate >= 0.54 {
                    reasons.push(format!(
                        "与{}同队胜率{:.0}%({}场)",
                        hero_short_name(a),
                        s.win_rate * 100.0,
                        s.games
                    ));
                }
            }
            let has_role = |want: &str| hero.primary_roles.iter().any(|r| r == want);
            if lacks_support && has_role("Support") {
                score += 3.0;
                reasons.push("补阵容支持位".into());
            }
            if lacks_carry && (has_role("Carry") || has_role("pos_1")) {
                score += 3.0;
                reasons.push("补核心输出位".into());
            }
            candidates.push(BpCandidate { hero: name.clone(), score, reasons });
        }
        candidates.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        candidates.truncate(8);
        candidates
    }

    /// 搜索含某属性/说明关键词的白名单装备（内部名 -> 明细），按价格降序。
    pub fn items_matching(&self, keyword: &str) -> Vec<(String, &ItemMeta)> {
        let kw = keyword.to_ascii_lowercase();
        let mut hits: Vec<(String, &ItemMeta)> = self
            .data
            .items
            .iter()
            .filter(|(name, it)| {
                self.is_valid_item(name)
                    && (it.attributes.iter().any(|a| a.to_ascii_lowercase().contains(&kw))
                        || it.abilities.iter().any(|a| {
                            a.title.to_ascii_lowercase().contains(&kw)
                                || a.description.to_ascii_lowercase().contains(&kw)
                        }))
            })
            .map(|(name, it)| (name.clone(), it))
            .collect();
        hits.sort_by_key(|(_, it)| std::cmp::Reverse(it.cost.unwrap_or(0)));
        hits
    }

    /// 按敌方英雄的伤害构成与技能特点归纳威胁标签，并给出克制装备建议。
    /// 这是启发式归纳（非实测克制胜率）：prompt 侧须表述为参考、结合实际对局确认。
    pub fn counter_hints(&self, enemies: &[String]) -> Vec<CounterHint> {
        const MAGIC_RESIST_KEYWORDS: [&str; 2] = ["magic resistance", "spell resistance"];
        let mut out = Vec::new();
        for enemy in enemies {
            let Some(hero) = self.hero(enemy) else { continue };
            let magic = hero
                .abilities
                .iter()
                .filter(|a| a.damage_type.contains("Magical"))
                .count();
            let physical = hero
                .abilities
                .iter()
                .filter(|a| a.damage_type.contains("Physical"))
                .count();
            let has_pure = hero.abilities.iter().any(|a| a.damage_type.contains("Pure"));
            let has_mobility = hero.abilities.iter().any(|a| {
                let hay = format!("{} {}", a.name, a.description).to_ascii_lowercase();
                ["blink", "leap", "charge", "dash", "teleport", "hook", "rush"]
                    .iter()
                    .any(|k| hay.contains(k))
            });
            let has_summons = hero.abilities.iter().any(|a| {
                let hay = a.description.to_ascii_lowercase();
                hay.contains("summon") || hay.contains("illusion")
            });
            let mut tags: Vec<String> = Vec::new();
            let mut suggested: Vec<String> = Vec::new();
            let mut push_item = |name: &str| {
                if self.is_valid_item(name) && !suggested.iter().any(|s| s == name) {
                    suggested.push(name.to_string());
                }
            };
            if magic >= 2 && magic >= physical {
                tags.push("高法伤".into());
                for kw in MAGIC_RESIST_KEYWORDS {
                    for (name, _) in self.items_matching(kw).into_iter().take(2) {
                        push_item(&name);
                    }
                }
                for name in ["black_king_bar", "hood_of_defiance", "pipe_of_insight"] {
                    push_item(name);
                }
            }
            if physical >= 2 && physical > magic {
                tags.push("高物理".into());
                for (name, _) in self.items_matching("armor").into_iter().take(3) {
                    push_item(&name);
                }
                for name in ["assault_cuirass", "shivas_guard"] {
                    push_item(name);
                }
            }
            if has_pure {
                tags.push("含纯伤(魔抗无效)".into());
                push_item("black_king_bar");
            }
            if has_mobility {
                tags.push("位移/先手".into());
                for name in ["blink", "force_staff", "shadow_blade"] {
                    push_item(name);
                }
            }
            if has_summons {
                tags.push("召唤/幻象".into());
                for name in ["bfury", "maelstrom", "mjollnir", "radiance"] {
                    push_item(name);
                }
            }
            suggested.truncate(4);
            out.push(CounterHint { enemy: enemy.clone(), tags, suggested_items: suggested });
        }
        out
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
                         "mana_costs": ["225"], "description": "damage per mana missing"}],
          "stats": {"win_rate": 0.481, "pub_pick": 365333, "pro_win_rate": 0.54, "pro_pick": 11,
                    "bracket_win_rates": [0.49, 0.49, 0.48],
                    "benchmarks": {"gold_per_min": 608},
                    "duration_win_rates": {"early": 0.45, "mid": 0.52, "late": 0.55},
                    "lane_stats": [{"lane_role": 1, "games": 800, "win_rate": 0.49}],
                    "item_popularity": [{"item": "bfury", "stage": "mid", "games": 145}]}
        }
      },
      "matchups": {
        "antimage>axe": {"games": 62, "wins": 27, "win_rate": 0.435, "advantage": 30},
        "axe>antimage": {"games": 62, "wins": 35, "win_rate": 0.565, "advantage": 70}
      },
      "synergies": {
        "antimage+crystal_maiden": {"games": 80, "wins": 44, "win_rate": 0.55}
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
        // 动态统计查询：总体胜率、对抗矩阵、组合、弱势对线。
        let stats = store.hero_stats("npc_dota_hero_antimage").unwrap();
        assert_eq!(stats.win_rate, Some(0.481));
        assert_eq!(stats.lane_stats[0].lane_role, 1);
        assert_eq!(stats.item_popularity[0].item, "bfury");
        assert_eq!(stats.item_popularity[0].stage, "mid");
        assert_eq!(store.matchup("npc_dota_hero_antimage", "npc_dota_hero_axe").unwrap().games, 62);
        assert_eq!(store.matchup("npc_dota_hero_axe", "npc_dota_hero_antimage").unwrap().wins, 35);
        assert_eq!(
            store.synergy("npc_dota_hero_crystal_maiden", "npc_dota_hero_antimage").unwrap().games,
            80
        );
        let weak = store.weak_matchups("npc_dota_hero_antimage", 30, 3);
        assert_eq!(weak.len(), 1);
        assert_eq!(weak[0].0, "npc_dota_hero_axe");
    }

    #[test]
    fn recommend_heroes_excludes_picked_and_banned() {
        let store = MetaStore::load_from_str(
            r#"{"patch_version":"7.42a","valid_items":[],
                "heroes":{
                  "npc_dota_hero_antimage":{"stats":{"win_rate":0.48,"pub_pick":1000}},
                  "npc_dota_hero_axe":{"stats":{"win_rate":0.52,"pub_pick":1000}},
                  "npc_dota_hero_crystal_maiden":{"primary_roles":["Support"],
                    "stats":{"win_rate":0.54,"pub_pick":1000}},
                  "npc_dota_hero_storm_spirit":{"stats":{"win_rate":0.52,"pub_pick":1000}},
                  "npc_dota_hero_medusa":{"stats":{"win_rate":0.60,"pub_pick":1000}}
                },
                "matchups":{
                  "crystal_maiden>axe":{"games":50,"wins":30,"win_rate":0.6},
                  "storm_spirit>axe":{"games":50,"wins":20,"win_rate":0.4}
                },
                "synergies":{
                  "antimage+crystal_maiden":{"games":80,"wins":44,"win_rate":0.55}
                }}"#,
        )
        .unwrap();
        let cands = store.recommend_heroes(
            &["npc_dota_hero_antimage".into()],
            &["npc_dota_hero_axe".into()],
            &["npc_dota_hero_medusa".into()],
            None,
        );
        let names: Vec<&str> = cands.iter().map(|c| c.hero.as_str()).collect();
        assert!(!names.contains(&"npc_dota_hero_medusa"), "banned excluded: {names:?}");
        assert!(!names.contains(&"npc_dota_hero_antimage"), "picked excluded");
        assert_eq!(cands[0].hero, "npc_dota_hero_crystal_maiden", "cands={cands:?}");
        assert!(cands[0].reasons.iter().any(|r| r.contains("支持位")));
        assert!(cands[0].reasons.iter().any(|r| r.contains("同队胜率")), "{:?}", cands[0].reasons);
    }

    #[test]
    fn recommend_heroes_turbo_mode_uses_turbo_winrate_and_mirror() {
        let store = MetaStore::load_from_str(
            r#"{"patch_version":"7.42a","valid_items":[],
                "heroes":{
                  "npc_dota_hero_axe":{"stats":{"win_rate":0.48,"turbo_win_rate":0.60,"turbo_pick":9000,"pub_pick":1000}},
                  "npc_dota_hero_medusa":{"stats":{"win_rate":0.55,"turbo_win_rate":0.50,"pub_pick":1000}}
                }}"#,
        )
        .unwrap();
        // 常规模式：medusa 胜率更高排第一（无其他分量时）。
        let ranked = store.recommend_heroes(&[], &[], &[], None);
        assert_eq!(ranked[0].hero, "npc_dota_hero_medusa");
        // Turbo 模式：axe 的 Turbo 胜率更高，排第一且理由标注 Turbo 胜率。
        let turbo = store.recommend_heroes(&[], &[], &[], Some("turbo"));
        assert_eq!(turbo[0].hero, "npc_dota_hero_axe");
        assert!(turbo[0].reasons.iter().any(|r| r.contains("Turbo胜率")), "{:?}", turbo[0].reasons);
        // 镜像规则：敌方已选 axe 时，排位模式排除、全选模式保留为候选。
        let enemy = vec!["npc_dota_hero_axe".to_string()];
        let ranked2 = store.recommend_heroes(&[], &enemy, &[], Some("ranked"));
        assert!(!ranked2.iter().any(|c| c.hero == "npc_dota_hero_axe"));
        let ap = store.recommend_heroes(&[], &enemy, &[], Some("allpick"));
        assert!(ap.iter().any(|c| c.hero == "npc_dota_hero_axe"));
    }

    #[test]
    fn bracket_preference_selects_segment_winrate() {
        let mut store = MetaStore::load_from_str(SAMPLE).unwrap();
        let stats = store.hero_stats("npc_dota_hero_antimage").unwrap().clone();
        // 无偏好：总体胜率。
        assert_eq!(store.win_rate_for(&stats), Some(0.481));
        // 段位 3 有样本（0.48）：用分段口径。
        store.set_bracket(Some(3));
        assert_eq!(store.win_rate_for(&stats), Some(0.48));
        // 段位 8 在样本里无数据（越界）：回退总体。
        store.set_bracket(Some(8));
        assert_eq!(store.win_rate_for(&stats), Some(0.481));
        // 非法段位被过滤。
        store.set_bracket(Some(9));
        assert_eq!(store.bracket(), None);
    }

    #[test]
    fn win_rate_labels_and_sample_sizes_follow_the_selected_population() {
        let mut store = MetaStore::load_from_str(SAMPLE).unwrap();
        let mut stats = HeroStats {
            win_rate: Some(0.481),
            pub_pick: 7000,
            bracket_win_rates: vec![0.51],
            ..Default::default()
        };
        store.set_bracket(Some(1));
        let bracket = store.win_rate_sample(&stats, false).unwrap();
        assert_eq!(
            (bracket.label.as_str(), bracket.rate, bracket.picks),
            ("段位1胜率", 0.51, None)
        );
        let fallback = store.win_rate_sample(&stats, true).unwrap();
        assert_eq!(
            (fallback.label.as_str(), fallback.picks),
            ("总体胜率", Some(7000))
        );
        stats.turbo_pick = 300;
        stats.turbo_win_rate = Some(0.45);
        let turbo = store.win_rate_sample(&stats, true).unwrap();
        assert_eq!(
            (turbo.label.as_str(), turbo.rate, turbo.picks),
            ("Turbo胜率", 0.45, Some(300))
        );
        store.set_bracket(Some(8));
        assert_eq!(
            store.win_rate_sample(&stats, false).unwrap().label,
            "总体胜率"
        );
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
        // 有内部估值的掉落物、共享物品不能当成商店购买选项。
        for name in ["royale_with_cheese", "tango_single", "refresher_shard"] {
            assert!(!store.is_valid_item(name), "{name}");
        }
        assert!(store.is_valid_item("ward_observer"));
        assert!(store.is_valid_item("boots"));
        assert!(store.check_progression_against_whitelist().is_empty());
        // 动态统计层已并入同一文件时应可查（sync_stats.py 生成后）。
        if store.hero_stats("npc_dota_hero_antimage").is_some() {
            assert!(!store.data().matchups.is_empty());
        }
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
