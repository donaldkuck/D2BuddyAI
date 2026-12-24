//! 玩家申报的分工只决定查哪组样本，不表示实时位置。
use d2buddy_core::GameSnapshot;
use d2buddy_meta::{Lane, LaneProfile, MetaStore};

pub(super) fn append_role(text: &mut String, lane: Option<Lane>) {
    let Some(lane) = lane else { return };
    text.push_str(&format!(
        "\n玩家自报分工为{}，不能据此推断当前位置。",
        lane.label()
    ));
    if lane.support() {
        text.push_str("辅助优先保人、反补和获取经验，不能仅因正补少就要求抢核心补刀。");
    }
}

#[cfg(any(feature = "voice-local", test))]
#[derive(Debug, PartialEq)]
pub(super) enum Declaration {
    Keep,
    Clear,
    Set(Lane),
}

/// 只接受第一人称陈述或简短的位置回答。“去帮中单”“对面四号位”不能改写玩家分工。
#[cfg(any(feature = "voice-local", test))]
pub(super) fn declaration(text: &str, role_reply: bool) -> Declaration {
    use Declaration::*;
    use Lane::*;
    let compact = text.replace(' ', "");
    let first = compact
        .trim_start_matches("教练")
        .trim_start_matches(['，', ',']);
    let clause = first
        .split(['，', ',', '。', '！', '!', '？', '?'])
        .next()
        .unwrap_or("");
    if first
        .strip_prefix(clause)
        .is_some_and(|tail| tail.starts_with(['?', '？']))
    {
        return Keep;
    }
    const ROLES: &[(&str, Lane)] = &[
        ("中单", Mid),
        ("中路", Mid),
        ("二号位", Mid),
        ("2号位", Mid),
        ("优势路核心", SafeCore),
        ("一号位", SafeCore),
        ("1号位", SafeCore),
        ("劣势路核心", OffCore),
        ("劣单", OffCore),
        ("三号位", OffCore),
        ("3号位", OffCore),
        ("劣势路辅助", OffSupport),
        ("四号位辅助", OffSupport),
        ("4号位辅助", OffSupport),
        ("四号位", OffSupport),
        ("4号位", OffSupport),
        ("优势路辅助", SafeSupport),
        ("五号位辅助", SafeSupport),
        ("5号位辅助", SafeSupport),
        ("五号位", SafeSupport),
        ("5号位", SafeSupport),
    ];
    if let Some(me) = clause.strip_prefix('我') {
        let me = me
            .strip_prefix("这把")
            .or_else(|| me.strip_prefix("这局"))
            .unwrap_or(me);
        if [
            "不打中",
            "不是中",
            "换路了",
            "换位置了",
            "不打辅助",
            "不打核心",
        ]
        .iter()
        .any(|s| me.starts_with(s))
            || (me.contains("号位") && (me.starts_with("不是") || me.starts_with("不打")))
        {
            return Clear;
        }
        let role = ["改打", "现在打", "玩", "打", "是", "走"]
            .iter()
            .find_map(|s| me.strip_prefix(s))
            .unwrap_or(me);
        if matches!(role, "辅助" | "核心" | "大哥" | "改辅助") {
            return Clear;
        }
        if role == "中" && matches!(me, "打中" | "走中" | "改打中") {
            return Set(Mid);
        }
        for &(name, lane) in ROLES {
            if let Some(rest) = role.strip_prefix(name) {
                if rest.is_empty()
                    || [
                        "怎么",
                        "这波",
                        "现在",
                        "一级",
                        "开局",
                        "该",
                        "接下来",
                        "要不要",
                        "前期",
                    ]
                    .iter()
                    .any(|prefix| rest.starts_with(prefix))
                {
                    return Set(lane);
                }
            }
        }
    } else if !first.contains(['?', '？']) {
        for &(name, lane) in ROLES {
            if (name != "中路" || role_reply) && first.trim_end_matches(['。', '！', '!']) == name
            {
                return Set(lane);
            }
        }
    }
    Keep
}

pub(super) fn sample<'a>(
    snapshot: &GameSnapshot,
    lane: Option<Lane>,
    store: &'a MetaStore,
) -> Option<(Lane, &'a LaneProfile)> {
    if snapshot.game_mode.as_deref() == Some("turbo")
        || snapshot.game_state.as_deref() == Some(d2buddy_core::STATE_POST_GAME)
    {
        return None;
    }
    let lane = lane?;
    Some((
        lane,
        store.lane_profile(snapshot.hero_name.as_deref()?, lane)?,
    ))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Topic {
    Skills,
    #[cfg(any(feature = "voice-local", test))]
    Items,
    #[cfg(any(feature = "voice-local", test))]
    Farm,
}

#[cfg(any(feature = "voice-local", test))]
pub(super) fn topic(text: &str, announced: bool) -> Option<Topic> {
    let asks = |terms: &str| terms.split_whitespace().any(|term| text.contains(term));
    if asks("多少金 金币 多少血 冷却 传送 队友 对面 敌方 先手 视野 复活 只报 买得起 多少钱")
        || super::immediate_purchase(text)
    {
        return None;
    }
    if asks("出装 怎么出 出什么 出啥 下一件 装备路线") {
        Some(Topic::Items)
    } else if asks("补刀怎么样 补刀如何 补刀水平 补刀落后 发育怎么样 补刀参考 职业补刀 补刀目标")
    {
        Some(Topic::Farm)
    } else if asks("加点 点什么 学什么 一级学 主升 主什么 开局 对线 怎么玩 职业选手")
        || (announced && text.chars().count() <= 10 && !asks("买 装备 补刀 能否 该不该"))
    {
        Some(Topic::Skills)
    } else {
        None
    }
}

/// 统计为历史选择，技能机制另从本地资料查。仅把所问的一个方面发给文本模型。
pub(super) fn append(
    text: &mut String,
    snapshot: &GameSnapshot,
    store: &MetaStore,
    lane: Option<Lane>,
    topic: Topic,
) {
    if snapshot.game_state.as_deref() == Some(d2buddy_core::STATE_POST_GAME) {
        return;
    }
    let Some(lane) = lane else {
        text.push_str(
            "\n玩家尚未说明本局分工，别猜位置或引用职业数字。若位置会改变建议，可问打几号位。",
        );
        return;
    };
    text.push_str(&format!(
        "\n玩家口述分工，对照组为{}。只用于选择样本，不能推断实时位置。",
        lane.label()
    ));
    let Some((_, p)) = sample(snapshot, Some(lane), store) else {
        text.push_str(
            "无可匹配的赛事样本。不能把其他位置的数据套过来或虚构职业选择。\
             不要让玩家查攻略、录像、热度。只说两句，合计不超过35字。",
        );
        match topic {
            Topic::Skills => text.push_str(
                "只讲加点取舍。根据同线搭档缺少的能力或自己的生存压力选择下一点，\
                 例如搭档缺控制就考虑补控制。不要讲进场时机，也别假设技能已学。",
            ),
            #[cfg(any(feature = "voice-local", test))]
            Topic::Items => text.push_str("按当前装备和缺口选一件规划，预算不够先攒钱。"),
            #[cfg(any(feature = "voice-local", test))]
            Topic::Farm => text.push_str("按本局分工给一个对线练习，别编补刀目标。"),
        }
        return;
    };
    let mut details = String::new();
    match topic {
        Topic::Skills => {
            let Some(hero) = snapshot.hero_name.as_deref().and_then(|s| store.hero(s)) else {
                return;
            };
            for (label, pick) in [
                ("首个加点", &p.first),
                ("前三次加点中至少两次选择", &p.twice_by_third),
            ] {
                if let Some(skill) = pick {
                    details.push_str(&format!(
                        " {label} {} {}/{}场。",
                        skill.name, skill.games, p.games
                    ));
                }
            }
            if let Some(skill) = p.first.as_ref().or(p.twice_by_third.as_ref()) {
                if let Some(a) = hero.abilities.iter().find(|a| a.name == skill.name) {
                    let desc: String = a.description.chars().take(380).collect();
                    details.push_str(&format!(" {}的基础机制 {desc}。", a.display_name));
                }
            }
            if !details.is_empty() {
                details.push_str("加点顺序不对应精确等级。只在符合当前等级和已学技能时建议，不能假设有可用技能点或已学会。");
            }
        }
        #[cfg(any(feature = "voice-local", test))]
        Topic::Items => {
            if snapshot.clock_time.is_some_and(|sec| sec > 900) {
                text.push_str("赛事出装只统计前15分钟，当前不按对线期路线回补。");
                return;
            }
            let mut affordable = false;
            for i in p
                .items
                .iter()
                .filter(|i| !snapshot.items.contains(&i.name))
                .take(5)
            {
                let Some(item) = store.item(&i.name) else {
                    continue;
                };
                let Some(cost) = item.cost else { continue };
                affordable |= snapshot.gold.is_some_and(|gold| i64::from(gold) >= cost);
                details.push_str(&format!(
                    " {} 全价{cost}金，前15分钟{}/{}场记录，购买者首条记录中位时间{}分{}秒。",
                    i.name,
                    i.games,
                    p.games,
                    i.median_sec / 60,
                    i.median_sec % 60
                ));
                details.push_str(
                    &item
                        .attributes
                        .iter()
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" / "),
                );
                if let Some(effect) = item.abilities.first() {
                    let line = effect.description.lines().next().unwrap_or("");
                    let effect_summary: String = line.chars().take(160).collect();
                    details.push_str(&format!(" {} {effect_summary}", effect.title));
                }
            }
            if !details.is_empty() {
                details.push_str("\n只选一件适合下一步规划的装备，效果仅可引用对应条目列出的属性或技能，禁止推断其他增益。\
                    别追赶已过的时间点，不能假定组件折价，已知金币时不要让玩家查余额。");
                if let Some(gold) = snapshot.gold.filter(|_| !affordable) {
                    details.push_str(&format!("仅有{gold}金，不够买以上任一成品。第一句说先攒钱，只规划一件，不得建议立即购买。"));
                }
            }
        }
        #[cfg(any(feature = "voice-local", test))]
        Topic::Farm => {
            for (minute, hits) in [(5, &p.lh5), (10, &p.lh10)] {
                if let Some(h) = hits {
                    details.push_str(&format!(
                        " {minute}分钟补刀中位数{}，下四分位{}。",
                        h.median, h.lower
                    ));
                }
            }
            if !details.is_empty() {
                details
                    .push_str("只在游戏时间对应时比较，不能插值、推断段位或把中位数当硬性指标。");
            }
        }
    }
    if details.is_empty() {
        text.push_str("该问题缺乏集中且可用的样本，别猜职业打法或给辅助设补刀目标。");
        return;
    }
    text.push_str(&format!(
        "\nOpenDota 赛事参考（{}时段，{}，{}场，边路按同线补刀分工估算）{}\
        历史选择不能证明最优或能提高胜率。优先给下一步及一个原因，不念英文。",
        store.patch_version(),
        lane.label(),
        p.games,
        details
    ));
}
