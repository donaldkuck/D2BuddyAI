//! 装备指代和出装建议分开。提到物品可以查价，明确推荐给本人的单件才跟踪。
use super::{clip, has};
use d2buddy_core::GameSnapshot;
use d2buddy_meta::MetaStore;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::coach) struct Item {
    pub key: &'static str,
    pub title: &'static str,
}

static NAMES: LazyLock<Vec<(String, Item)>> = LazyLock::new(|| {
    let mut names = Vec::new();
    for row in include_str!("../../../../../data/item_names.tsv").lines() {
        if row.is_empty() || row.starts_with('#') {
            continue;
        }
        let mut fields = row.split('\t');
        let key = fields.next().unwrap();
        let title = fields.next().unwrap();
        let item = Item { key, title };
        for word in fields.chain([title, key]) {
            names.push((word.to_ascii_lowercase(), item));
        }
    }
    names.sort_by_key(|(alias, _)| std::cmp::Reverse(alias.len()));
    names
});

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(in crate::coach) enum Reference {
    #[default]
    None,
    One(Item),
    Several,
}

impl Reference {
    pub fn title_for(key: &str) -> Option<&'static str> {
        NAMES
            .iter()
            .find(|(_, item)| item.key == key)
            .map(|(_, item)| item.title)
    }

    /// 只在首句明确指出顺序、其余装备仅用于劝暂缓时消解指代。
    /// 不用这一结果登记购买计划，避免把后续规划当成本次购买。
    pub fn next_recommendation(answer: &str, store: &MetaStore) -> Option<Self> {
        let (first, rest) = answer.trim().split_once('。')?;
        let target = ["下一件", "第二件", "第三件", "第2件", "第3件"]
            .iter()
            .find_map(|prefix| first.strip_prefix(prefix))?;
        let item = Self::short_answer(target.trim_start_matches(['出', '买', '做']), store)?;
        for clause in rest.split(['，', ',', '。', '；', '！', '？']) {
            let other = Self::parse(clause, store);
            if other == Self::None || other == item {
                continue;
            }
            let deferred = ["别急着买", "先别买", "先不买", "暂缓"]
                .iter()
                .find_map(|prefix| clause.trim().strip_prefix(prefix))?;
            if Self::short_answer(deferred, store) != Some(other) {
                return None;
            }
        }
        Some(item)
    }

    pub fn short_answer(text: &str, store: &MetaStore) -> Option<Self> {
        let text = text
            .trim_start_matches("是")
            .to_ascii_lowercase()
            .replace([' ', '　'], "");
        NAMES
            .iter()
            .find(|(name, item)| *name == text && store.is_valid_item(item.key))
            .map(|(_, item)| Self::One(*item))
    }

    pub fn parse(text: &str, store: &MetaStore) -> Self {
        let text = text.to_ascii_lowercase().replace([' ', '　'], "");
        let mut found = Self::None;
        let mut spans = Vec::new();
        // 长词优先，避免把“大魔棒”拆成“魔棒”，或把大隐刀识别成两件装备。
        for (word, item) in NAMES.iter() {
            for (start, _) in text.match_indices(word) {
                let end = start + word.len();
                if spans.iter().any(|&(a, b)| a < end && start < b) {
                    continue;
                }
                let identifier = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
                if word.is_ascii()
                    && (text[..start].ends_with(identifier) || text[end..].starts_with(identifier))
                {
                    continue;
                }
                if !store.is_valid_item(item.key) || store.item(item.key).is_none() {
                    continue;
                }
                spans.push((start, end));
                if found != Self::None && found != Self::One(*item) {
                    return Self::Several;
                }
                found = Self::One(*item);
            }
        }
        found
    }

    pub fn quote(
        self,
        text: &str,
        s: Option<&GameSnapshot>,
        store: &MetaStore,
        stash: &[String],
    ) -> String {
        let item = match self {
            Self::None => return super::ASK_NAME.into(),
            Self::Several => return super::ASK_WHICH.into(),
            Self::One(item) => item,
        };
        let Some(price) = item.price(store) else {
            return format!("暂时查不到{}的完整价格。", item.title);
        };
        let credit = s
            .filter(|_| !has(text, "全价 整价 不算配件 不扣配件"))
            .map_or(0, |snap| {
                super::super::build::component_credit(item.key, snap, stash, store)
            });
        let needed = price - credit;
        if has(text, "只报数字 只要数字") {
            if price == 0 || !has(text, "还差 还缺 差多少 缺多少") {
                return price.to_string();
            }
            if let Some(gold) = s.and_then(|s| s.gold).filter(|&g| g >= 0) {
                return (needed - i64::from(gold)).max(0).to_string();
            }
        }
        if price == 0 {
            return format!("{}免费，先看商店有没有库存。", item.title);
        }
        let mut line = format!("{}全价{}金。", item.title, price);
        if s.is_some_and(|s| item.owned(s)) {
            line.push_str("你身上已有这件。");
        } else if stash.iter().any(|k| k == item.key) {
            line.push_str("储藏处已有这件。");
        } else if has(
            text,
            "还差 还缺 差多少 缺多少 买得起 够不够 够吗 能买 还要攒",
        ) {
            match s.and_then(|s| s.gold).filter(|&g| g >= 0).map(i64::from) {
                Some(gold) if gold >= price => line.push_str("现有金币够付全价。"),
                Some(gold) if credit > 0 && gold >= needed => {
                    line.push_str("扣掉直接配件后，现有金币预计足够。")
                }
                Some(gold) if credit > 0 => {
                    line.push_str(&format!("扣掉直接配件后，估算还差{}金。", needed - gold))
                }
                Some(gold) => line.push_str(&format!("不算已有配件，还差{}金。", price - gold)),
                None => line.push_str("当前金币未知，算不了差额。"),
            }
        }
        line
    }
}

impl Item {
    fn price(self, store: &MetaStore) -> Option<i64> {
        store.item(self.key)?.cost.filter(|&price| price >= 0)
    }

    fn owned(self, s: &GameSnapshot) -> bool {
        s.items.iter().any(|key| key == self.key)
    }
}

#[derive(Debug)]
pub(super) struct Plan {
    pub item: Item,
    at: i64,
    advice: String,
    seen: bool,
    notified: bool,
    price: i64,
}

impl Plan {
    pub fn withdrawn(&self, answer: &str, mentioned: Reference) -> bool {
        mentioned == Reference::One(self.item)
            && has(
                answer,
                "不建议出 不要出 别出 别买 不要买 不买 不出 不用买 不用出 放弃 暂缓",
            )
    }
    pub fn recommendation(
        answer: &str,
        item: Reference,
        s: &GameSnapshot,
        store: &MetaStore,
        asked_to_buy: bool,
    ) -> Option<Self> {
        let Reference::One(item) = item else {
            return None;
        };
        let at = s.clock_time?;
        let proposal = answer
            .split(['。', '！', '，', ',', '!'])
            .next()
            .unwrap_or("");
        if has(proposal,"对面 敌方 对手 队友 给他 给她")
            || !super::playing(s) || s.hero_name.is_none() || at < 0 || item.owned(s)
            || answer.contains(['？','?'])
            || has(answer,"不要 别出 别买 别做 不买 不出 不建议 不用 不急 暂缓 不推荐 不需要 不合适 没必要 他出 他买 她出 她买 你有 已经 已有 之前 刚才 上次 原计划 如果 要是 除非 假如 看情况 或者")
        {return None;}
        let direct = has(answer, "先出 先买 先补 优先出 优先买 优先做 建议出 建议买 推荐出 推荐买 下一件出 直接出 直接买");
        let short = asked_to_buy
            && (answer.starts_with(['出', '买', '补', '做'])
                || has(
                    answer,
                    "建议 推荐 可以出 可以买 先做 优先 出一 买一 补一 攒钱出 再出",
                )
                || Reference::short_answer(super::clean(answer), store).is_some());
        if !direct && !short {
            return None;
        }
        Some(Self {
            item,
            at,
            advice: clip(answer, 100),
            seen: false,
            notified: false,
            price: item.price(store).filter(|&v| v > 0)?,
        })
    }

    pub fn observe(&mut self, s: &GameSnapshot) -> bool {
        let Some(now) = s.clock_time else {
            return false;
        };
        self.seen |= self.item.owned(s);
        super::playing(s) && now >= self.at && now - self.at <= 300
    }

    pub fn describe(&self, s: &GameSnapshot) -> String {
        let status = if self.item.owned(s) {
            "现在身上能看到这件。"
        } else if self.seen {
            "之前观察到你带过这件，当前未确认。"
        } else {
            "暂时没确认你拿到这件。"
        };
        format!("当时的建议是，{}{}", self.advice, status)
    }

    pub fn relevant(&self, item: Item, s: &GameSnapshot) -> bool {
        self.item == item
            && !self.seen
            && !self.item.owned(s)
            && !s.items.is_empty()
            && s.gold.is_some_and(|g| i64::from(g) >= self.price)
            && s.clock_time
                .is_some_and(|t| (30..=300).contains(&(t - self.at)))
    }

    pub fn crossed(&mut self, old: &GameSnapshot, new: &GameSnapshot) -> Option<Item> {
        if self.notified
            || !self.relevant(self.item, new)
            || old.hero_name != new.hero_name
            || new.hero_name.is_none()
            || !super::playing(old)
            || old.alive != Some(true)
            || !(0..=5).contains(&new.clock_time?.checked_sub(old.clock_time?)?)
            || !old
                .gold
                .is_some_and(|g| g >= 0 && i64::from(g) < self.price)
        {
            return None;
        }
        self.notified = true;
        Some(self.item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_cover_the_store_and_never_collide() {
        let store = MetaStore::load(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/meta_current.json"),
        )
        .unwrap();
        let mut seen = std::collections::HashMap::new();
        for (word, item) in NAMES.iter() {
            assert!(!word.is_empty());
            assert!(store.is_valid_item(item.key));
            if let Some(old) = seen.insert(word, item) {
                assert_eq!(old, item, "{word}");
            }
            assert_eq!(
                Reference::parse(word, &store),
                Reference::One(*item),
                "{word}"
            );
        }
        for key in &store.data().valid_items {
            assert!(NAMES.iter().any(|(_, i)| i.key == key), "{key}");
        }
    }
}
