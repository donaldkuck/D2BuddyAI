//! 对手分三种依据。玩家点名咨询只管本轮，明确申报对线可短暂沿用，画面只管当前帧。
use d2buddy_core::GameSnapshot;
use d2buddy_llm::ChatPrompt;
use d2buddy_meta::{GuideBook, MetaStore};

const PLAYING: &str = "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS";

fn healthy(s: &GameSnapshot) -> bool {
    s.game_state.as_deref() == Some(PLAYING)
        && s.alive == Some(true)
        && s.status.health_pct.is_some_and(|hp| hp > 25)
}

pub(super) fn ready(s: &GameSnapshot, key: &str) -> bool {
    healthy(s) && castable(s, key)
}

pub(super) fn castable(s: &GameSnapshot, key: &str) -> bool {
    s.alive == Some(true)
        && s.status.abilities.iter().any(|a| {
            a.name.as_deref() == Some(key)
                && a.level.is_some_and(|v| v > 0)
                && a.cooldown == Some(0)
                && a.can_cast == Some(true)
        })
}

pub(super) fn ready_lesson<'a>(
    s: &GameSnapshot,
    store: &'a MetaStore,
    requested: Option<&str>,
) -> Option<&'a d2buddy_meta::SkillLesson> {
    store
        .guides()
        .hero(s.hero_name.as_deref()?)?
        .skills
        .iter()
        .find(|k| requested.is_none_or(|want| want == k.ability) && ready(s, &k.ability))
}

pub(super) fn append_skill_hint(
    p: &mut ChatPrompt,
    s: &GameSnapshot,
    store: &MetaStore,
    requested: Option<&str>,
) {
    let Some(skill) = ready_lesson(s, store, requested) else {
        return;
    };
    p.user.push_str(&format!(
        "\n玩家的{}练习建议（本地条件提示，结合眼前局势，勿假设目标或队友在场）{}",
        skill.title, skill.play
    ));
}

#[derive(Debug)]
struct Opponent {
    hero: String,
    enemy: String,
    since: i64,
    coached: bool,
}

/// 一个已确认的主动提示携带原始技能名，排队或播放中技能不再可用就撤销。
#[derive(Debug, Clone)]
pub(super) struct Reminder {
    pub enemy: String,
    pub ability: String,
    pub line: String,
}

#[derive(Default)]
pub(super) struct Matchups {
    opponent: Option<Opponent>,
}

impl Matchups {
    pub fn clear(&mut self) {
        self.opponent = None;
    }

    pub fn observe(&mut self, s: &GameSnapshot, allies: &[String], enemies: &[String]) {
        let Some(rival) = &self.opponent else { return };
        if s.game_state.as_deref() != Some(PLAYING)
            || s.hero_name.as_deref() != Some(&rival.hero)
            || s.clock_time
                .is_none_or(|now| now < rival.since || now > 600 || now - rival.since > 240)
            || !compatible(&rival.enemy, allies, enemies)
        {
            self.clear();
        }
    }

    /// 借用已有的二三级升级提醒，不再单独打断玩家。
    pub fn append_level_tip(&self, p: &mut ChatPrompt, s: &GameSnapshot, store: &MetaStore) {
        let book = store.guides();
        if let Some(rival) = &self.opponent {
            if let Some(plan) = book
                .plans(&rival.hero, &rival.enemy)
                .find(|plan| ready(s, &plan.ability))
            {
                p.user.push_str(&format!(
                    "\n若仍和玩家刚才口述的对手对线，可参考这条技能建议。{} 不推断对方位置或技能状态。",
                    plan.tip
                ));
                return;
            }
        }
        append_skill_hint(p, s, store, None);
    }

    pub fn valid(&self, hint: &Reminder, s: &GameSnapshot) -> bool {
        self.opponent.as_ref().is_some_and(|r| {
            r.enemy == hint.enemy
                && s.clock_time
                    .is_some_and(|t| t >= r.since && t <= 600 && t - r.since <= 240)
                && s.hero_name.as_deref() == Some(&r.hero)
                && ready(s, &hint.ability)
        })
    }

    pub fn newly_ready(
        &mut self,
        old: &GameSnapshot,
        new: &GameSnapshot,
        book: &GuideBook,
    ) -> Option<Reminder> {
        let rival = self.opponent.as_mut()?;
        let t = new.clock_time?;
        if rival.coached
            || !healthy(old)
            || !healthy(new)
            || old.hero_name != new.hero_name
            || new.hero_name.as_deref() != Some(&rival.hero)
            || !(0..=5).contains(&(t.checked_sub(old.clock_time?)?))
            || !(25..=240).contains(&(t - rival.since))
            || t > 600
        {
            return None;
        }
        let plan = book.plans(&rival.hero, &rival.enemy).find(|plan| {
            ready(new, &plan.ability)
                && old.status.abilities.iter().any(|slot| {
                    slot.name.as_deref() == Some(&plan.ability)
                        && (slot.level == Some(0) || slot.cooldown.is_some_and(|cd| cd > 0))
                })
        })?;
        let skill = book.hero(&rival.hero)?.skill(&plan.ability)?;
        rival.coached = true;
        Some(Reminder {
            enemy: rival.enemy.clone(),
            ability: plan.ability.clone(),
            line: format!("{}可用了。{}", skill.title, plan.tip),
        })
    }
}

fn compatible(enemy: &str, allies: &[String], enemies: &[String]) -> bool {
    !allies.iter().any(|name| name == enemy)
        && (enemies.len() < 5 || enemies.iter().any(|name| name == enemy))
}

#[cfg(any(feature = "voice-local", test))]
mod questions {
    use super::super::{GameContext, Turn};
    use super::*;
    use d2buddy_meta::SkillLesson;
    use std::sync::Arc;

    fn contains(text: &str, words: &str) -> bool {
        words.split_whitespace().any(|word| text.contains(word))
    }

    fn clean(s: &str) -> String {
        s.replace([' ', '　'], "")
            .trim_matches(['。', '？', '?', '！', '!', ',', '，'])
            .to_owned()
    }

    /// 技能名只在所属英雄内匹配。不能因为敌方和己方都有“闪烁”就替换施法者。
    fn skill_question<'a>(
        text: &str,
        book: &'a GuideBook,
        own: &'a str,
        opponent: Option<&'a str>,
    ) -> Option<(&'a str, &'a SkillLesson)> {
        let (hero, title) = if let Some(skill) = text.strip_suffix("怎么用") {
            let title = match skill.split_once('的') {
                Some(("我", title)) => title,
                Some((name, title)) if book.resolve(name) == Some(own) => title,
                Some(_) => return None,
                None => skill.strip_prefix('我').unwrap_or(skill),
            };
            (own, title)
        } else {
            let skill = ["怎么躲", "怎么防", "怎么应对", "怎么处理"]
                .iter()
                .find_map(|q| text.strip_prefix(q).or_else(|| text.strip_suffix(q)))?;
            let (name, title) = skill
                .split_once('的')
                .or_else(|| skill.strip_suffix("大招").map(|n| (n, "大招")))?;
            let enemy = match name {
                "他" | "她" => opponent?,
                other => book.resolve(other)?,
            };
            if enemy == own {
                return None;
            }
            (enemy, title)
        };
        let skill = book.hero(hero)?.skills.iter().find(|s| {
            (title == "大招" && s.ultimate)
                || s.title
                    .trim_end_matches(['！', '!'])
                    .eq_ignore_ascii_case(title.trim_end_matches(['！', '!']))
        })?;
        Some((hero, skill))
    }

    /// 只接受属于正确句式的完整短名，避免把“小小心一点”“敌法师队友”等片段当成对手。
    fn target<'a>(
        book: &'a GuideBook,
        text: &str,
        own: &str,
        reply: bool,
    ) -> Option<(&'a str, bool)> {
        if contains(
            text,
            "队友 我方 我们家 假如 如果 可能 好像 不是 没有 猜测 举例 假设 谁是",
        ) {
            return None;
        }
        let mut t = text
            .trim_start_matches("教练")
            .trim_start_matches(['，', ',']);
        if let Some((first, tail)) = t.split_once(['，', ',', '。']) {
            if first.starts_with('我')
                && (contains(first, "号位 中单 中路 劣单 优势路 劣势路")
                    || first.strip_prefix("我是").and_then(|x| book.resolve(x)) == Some(own))
            {
                t = tail;
            }
        }
        let t = t.trim_end_matches(['。', '?', '？', '！', '!']);
        if reply {
            let name = t.strip_prefix("是").unwrap_or(t);
            if let Some(id) = book.resolve(name) {
                return Some((id, true));
            }
        }
        let declaration = [
            "我现在对线的是",
            "我这局对线的是",
            "我这局对线",
            "我对线的是",
            "我对线是",
            "我对线",
            "我的对线对手是",
            "对线的是",
            "对线换成了",
            "我现在对线",
            "我在对线",
        ]
        .iter()
        .find_map(|prefix| t.strip_prefix(prefix));
        let together = t.strip_prefix("我在和").or_else(|| t.strip_prefix("我和"));
        let mut name = declaration
            .or(together)
            .or_else(|| {
                [
                    "对线",
                    "怎么打",
                    "怎么对付",
                    "怎么克制",
                    "怎么防",
                    "打",
                    "对面是",
                    "对面",
                    "敌方",
                ]
                .iter()
                .find_map(|prefix| t.strip_prefix(prefix))
            })
            .unwrap_or(t);
        if let Some((left, right)) = name.split_once('打') {
            if book.resolve(left) == Some(own) {
                name = right;
            }
        }
        for suffix in [
            "该怎么打",
            "怎么打他",
            "应该怎么打",
            "怎么对线",
            "怎么克制",
            "怎么应对",
            "要注意什么",
            "怎么防",
            "怎么打",
            "怎么换血",
            "怎么耗血",
            "如何打",
            "怎么办",
        ] {
            if let Some(stripped) = name.strip_suffix(suffix) {
                name = stripped.trim_end_matches(['，', ',', '。']);
                break;
            }
        }
        if together.is_some() && !name.ends_with("对线") {
            return None;
        }
        name = name.strip_suffix("对线").unwrap_or(name);
        let explicit = declaration.is_some() || together.is_some();
        let id = book.resolve(name)?;
        (explicit || name != t).then_some((id, explicit))
    }

    #[derive(Debug)]
    pub(crate) struct View {
        book: Arc<GuideBook>,
        own: String,
        ready: Vec<String>,
        allies: Vec<String>,
        enemies: Vec<String>,
    }

    impl View {
        fn new(ctx: &GameContext, store: &MetaStore) -> Option<Self> {
            let s = ctx.latest.as_ref()?;
            // 低血量仍可查询对手的防范方法。主动教学和进攻组合继续使用更严格的 ready。
            if s.game_state.as_deref() != Some(PLAYING) || s.alive != Some(true) {
                return None;
            }
            let own = s.hero_name.as_ref()?;
            let book = store.guides();
            let ready = book
                .hero(own)?
                .skills
                .iter()
                .filter(|skill| ready(s, &skill.ability))
                .map(|skill| skill.ability.clone())
                .collect();
            let (allies, enemies, _) = ctx.sides();
            Some(Self {
                book: book.clone(),
                own: own.clone(),
                ready,
                allies: allies.to_vec(),
                enemies: enemies.to_vec(),
            })
        }

        fn action(&self, enemy: &str) -> Option<String> {
            self.counter(enemy, None)
        }

        fn counter(&self, enemy: &str, threat: Option<&SkillLesson>) -> Option<String> {
            if enemy == self.own || !compatible(enemy, &self.allies, &self.enemies) {
                return None;
            }
            let hero = self.book.hero(enemy)?;
            if let Some(plan) = self.book.plans(&self.own, enemy).find(|p| {
                threat.is_none_or(|s| s.ability == p.threat) && self.ready.contains(&p.ability)
            }) {
                return Some(plan.tip.clone());
            }
            Some(match threat {
                Some(s) => format!("防{}，{}", s.title, s.avoid),
                None => hero.skills.first()?.avoid.clone(),
            })
        }

        pub(crate) fn frame_hint(&self, names: &[String]) -> Option<String> {
            let [name] = names else { return None };
            let enemy = self.book.resolve(name)?;
            let line = self.action(enemy)?;
            Some(format!("本帧红色血条附近识别到{}。仅作应对参考，不能据此断言技能已学、冷却状态或对线分工。{line}", self.book.hero(enemy)?.zh))
        }
    }

    impl GameContext {
        /// 短期话题来自玩家点名，只用于理解“他”。不会登记成对线对手或触发提醒。
        pub(in crate::coach) fn named_opponent(
            &self,
            text: &str,
            store: &MetaStore,
        ) -> Option<String> {
            let own = self.latest.as_ref()?.hero_name.as_deref()?;
            let book = store.guides();
            let t = clean(text);
            let (allies, enemies, _) = self.sides();
            let subject = target(book, &t, own, false)
                .map(|(id, _)| id)
                .or_else(|| skill_question(&t, book, own, None).map(|(id, _)| id))?;
            (subject != own && compatible(subject, allies, enemies)).then(|| subject.to_owned())
        }

        pub(crate) fn matchup_question(
            &mut self,
            text: &str,
            store: &MetaStore,
            reply: bool,
        ) -> Option<Turn> {
            let t = clean(text);
            if matches!(
                t.as_str(),
                "换线了"
                    | "我换线了"
                    | "换路了"
                    | "我换路了"
                    | "对线换人了"
                    | "我说错了"
                    | "忘掉对线"
                    | "不是他"
                    | "我不对线了"
            ) || t.starts_with("我对线的不是")
                || t.starts_with("我不对线")
            {
                self.matchups.clear();
                return Some(Turn::local("已清掉这次对线记录。".into()));
            }
            let s = self.latest.as_ref()?;
            if s.game_state.as_deref() != Some(PLAYING)
                || contains(&t, "装备 出装 金币 还有几秒 冷却 技能加点 学什么 该买 怎么出 补刀多少 死因 职业 截图 看画面 小地图")
            {
                return None;
            }
            let book = store.guides();
            let own = s.hero_name.as_deref()?;
            let asked = target(book, &t, own, reply);
            let uncertain =
                text.trim_end().ends_with(['？', '?']) && !contains(&t, "怎么 如何 注意什么");
            if let Some((enemy, true)) = asked.filter(|_| !uncertain) {
                let (allies, enemies, _) = self.sides();
                if enemy == own || !compatible(enemy, allies, enemies) {
                    self.matchups.clear();
                    return Some(Turn::local(
                        "这名英雄和己方阵容或已知选人冲突，先确认一下对手。".into(),
                    ));
                }
                if let Some(since) = s.clock_time.filter(|t| (0..600).contains(t)) {
                    if self
                        .matchups
                        .opponent
                        .as_ref()
                        .is_none_or(|e| e.enemy != enemy)
                    {
                        self.matchups.opponent = Some(Opponent {
                            hero: own.into(),
                            enemy: enemy.into(),
                            since,
                            coached: false,
                        });
                    }
                }
            }
            let general = matches!(
                t.as_str(),
                "对线怎么打"
                    | "对线要注意什么"
                    | "我对线怎么打"
                    | "对线怎么办"
                    | "我怎么对线"
                    | "怎么打他"
                    | "怎么防他"
            );
            let self_skill = matches!(
                t.as_str(),
                "我的技能怎么用" | "我这英雄怎么对线" | "给我一个技能技巧" | "这英雄怎么对线"
            );
            let declared = self.matchups.opponent.as_ref().map(|e| e.enemy.as_str());
            let rival = if t.contains(['他', '她']) {
                self.conversation.subject().or(declared)
            } else {
                declared
            };
            let named = skill_question(&t, book, own, rival);
            if asked.is_none() && !general && !self_skill && named.is_none() {
                return None;
            }
            if s.alive == Some(false) {
                return Some(Turn::local("先等复活，回线前看兵线和队友的位置。".into()));
            }
            let view = View::new(self, store)?;
            if let Some((hero, skill)) = named {
                if hero != own {
                    return view.counter(hero, Some(skill)).map(Turn::local);
                }
                return Some(Turn::local(if castable(s, &skill.ability) {
                    format!("{}，{}", skill.title, skill.play)
                } else {
                    format!("还没确认{}能用，先别按它安排这波。", skill.title)
                }));
            }
            if !self_skill {
                let enemy = asked.map(|(id, _)| id).or(rival);
                if let Some(enemy) = enemy {
                    return view.action(enemy).map(Turn::local);
                }
            }
            if self_skill {
                let skills = &book.hero(own)?.skills;
                let defense = super::super::tactics::defensive_option(s);
                let tip = skills
                    .iter()
                    .filter(|k| castable(s, &k.ability))
                    .min_by_key(|k| defense != Some(k.title.as_str()));
                return Some(Turn::local(
                    tip.map(|k| format!("{}，{}", k.title, k.play))
                        .unwrap_or_else(|| "还没确认有对应技能可用，先站在安全侧。".into()),
                ));
            }
            let mut turn = Turn::local("先站在有退路的一侧。你在和谁对线？".into());
            turn.topic = Some("对线怎么打".into());
            Some(turn)
        }

        pub(crate) fn scene_view(&self, text: &str, store: &MetaStore) -> Option<View> {
            (super::super::combat_decision(text)
                || contains(text, "对线 怎么打 换血 打团 先手 进场 消耗 怎么防"))
            .then(|| View::new(self, store))
            .flatten()
        }
    }
}
#[cfg(any(feature = "voice-local", test))]
pub(super) use questions::View;
