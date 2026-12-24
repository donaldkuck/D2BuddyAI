//! 手写教学和 Valve 技能标识分开保存。加点、技能等级、是否能施法只能由调用方确认。
use super::MetaStore;
use anyhow::{ensure, Result};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillLesson {
    pub ability: String,
    pub title: String,
    /// Valve 的技能类别。只用于按名称查教学，施法判断仍读取 GSI。
    #[serde(default)]
    pub ultimate: bool,
    pub play: String,
    pub avoid: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeroGuide {
    pub id: u32,
    pub zh: String,
    pub en: String,
    pub aliases: Vec<String>,
    pub skills: Vec<SkillLesson>,
}

impl HeroGuide {
    pub fn skill(&self, name: &str) -> Option<&SkillLesson> {
        self.skills.iter().find(|s| s.ability == name)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchPlan {
    pub hero: String,
    pub enemy: String,
    pub ability: String,
    pub threat: String,
    pub tip: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideBook {
    pub patch: String,
    pub source: String,
    pub checked_at: String,
    heroes: HashMap<String, HeroGuide>,
    pairs: Vec<MatchPlan>,
    #[serde(skip)]
    names: HashMap<String, String>,
}

fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '.' | '’' | '\''))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl GuideBook {
    pub fn parse(data: &[u8], store: &MetaStore) -> Result<Self> {
        let mut book: Self = serde_json::from_slice(data)?;
        ensure!(
            book.patch == store.patch_version()
                && !book.patch.is_empty()
                && book.source == "https://www.dota2.com/datafeed/herodata"
                && !book.checked_at.is_empty(),
            "英雄教学的资料版本或来源不匹配"
        );
        let mut ids = HashSet::new();
        for (key, entry) in &book.heroes {
            let Some(meta) = store.hero(key) else {
                anyhow::bail!("英雄教学含未知英雄 {key}")
            };
            ensure!(
                entry.id != 0 && ids.insert(entry.id) && !entry.skills.is_empty(),
                "英雄标识或教学为空 {key}"
            );
            for name in [&entry.zh, &entry.en, key, &meta.display_name]
                .into_iter()
                .chain(&entry.aliases)
            {
                let alias = normalize(name);
                ensure!(!alias.is_empty(), "空英雄名 {key}");
                if let Some(old) = book.names.insert(alias, key.clone()) {
                    ensure!(old == *key, "英雄别名冲突 {name}");
                }
            }
            let mut seen = HashSet::new();
            let mut titles = HashSet::new();
            for skill in &entry.skills {
                ensure!(
                    seen.insert(&skill.ability)
                        && titles.insert(normalize(&skill.title))
                        && !skill.title.trim().is_empty()
                        && !skill.play.trim().is_empty()
                        && !skill.avoid.trim().is_empty()
                        && meta.abilities.iter().any(|a| a.name == skill.ability),
                    "{key} 的教学技能无效 {}",
                    skill.ability
                );
            }
        }
        let mut unique = HashSet::new();
        for pair in &book.pairs {
            ensure!(
                pair.hero != pair.enemy
                    && !pair.tip.trim().is_empty()
                    && unique.insert((&pair.hero, &pair.enemy, &pair.ability, &pair.threat))
                    && book
                        .hero(&pair.hero)
                        .and_then(|h| h.skill(&pair.ability))
                        .is_some()
                    && book
                        .hero(&pair.enemy)
                        .and_then(|h| h.skill(&pair.threat))
                        .is_some(),
                "对线教学引用无效 {} / {}",
                pair.hero,
                pair.enemy
            );
        }
        Ok(book)
    }

    pub fn hero(&self, name: &str) -> Option<&HeroGuide> {
        self.heroes.get(name)
    }

    /// 只对一个完整名称消歧，禁止在任意文本中搜索短别名。
    pub fn resolve(&self, name: &str) -> Option<&str> {
        self.names.get(&normalize(name)).map(String::as_str)
    }

    pub fn plans<'a>(
        &'a self,
        hero: &'a str,
        enemy: &'a str,
    ) -> impl Iterator<Item = &'a MatchPlan> {
        self.pairs
            .iter()
            .filter(move |p| p.hero == hero && p.enemy == enemy)
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.heroes.len(),
            self.heroes.values().map(|x| x.skills.len()).sum(),
            self.pairs.len(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn store() -> MetaStore {
        MetaStore::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/meta_current.json"))
            .unwrap()
    }

    #[test]
    fn guide_names_are_exact_and_unambiguous() {
        let store = store();
        let book = store.guides();
        for (key, hero) in &book.heroes {
            for name in [&hero.zh, &hero.en, key].into_iter().chain(&hero.aliases) {
                assert_eq!(book.resolve(name), Some(key.as_str()));
            }
        }
        assert_eq!(
            book.resolve(" OD "),
            Some("npc_dota_hero_obsidian_destroyer")
        );
        assert_eq!(book.resolve("毒龙"), book.resolve("viPer"));
        assert_eq!(book.resolve("anti mage"), Some("npc_dota_hero_antimage"));
        assert_eq!(book.resolve("小小心一点"), None);
        assert_eq!(book.resolve("敌方 毒龙"), None);
    }

    #[test]
    fn mismatched_patch_misattribution_and_alias_collisions_fail_closed() {
        let store = store();
        let data: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../data/hero_guides.json")).unwrap();
        for (path, wrong) in [
            ("/patch", "future"),
            ("/source", "unknown"),
            ("/heroes/npc_dota_hero_viper/aliases/0", "黑鸟"),
            (
                "/heroes/npc_dota_hero_viper/skills/0/ability",
                "antimage_blink",
            ),
            ("/heroes/npc_dota_hero_viper/skills/0/play", " "),
            ("/pairs/0/threat", "untracked"),
            ("/pairs/0/ability", "untracked"),
        ] {
            let mut bad = data.clone();
            *bad.pointer_mut(path).unwrap() = wrong.into();
            assert!(
                GuideBook::parse(&serde_json::to_vec(&bad).unwrap(), &store).is_err(),
                "{path}"
            );
        }
    }
}
