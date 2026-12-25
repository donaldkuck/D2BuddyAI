//! 仅导出看板需要的字段，与手动生成器使用同一份离线模板。
use super::{Drill, Lane, MetaStore, Path, Practice};
use serde_json::json;
use std::collections::BTreeMap;

impl Practice {
    fn dashboard_rows(&self, store: &MetaStore) -> Vec<serde_json::Value> {
        let names: BTreeMap<_, _> = include_str!("../../../../../data/item_names.tsv")
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\t');
                Some((parts.next()?, parts.next()?))
            })
            .collect();
        self.records.iter().enumerate().map(|(i,r)|{
            let lane=match r.lane{
                Lane::SafeCore=>"一号位",Lane::Mid=>"中单",Lane::OffCore=>"三号位",Lane::OffSupport=>"四号位",Lane::SafeSupport=>"五号位"
            };
            let drill=match r.drill{
                Drill::LastHit5=>"前五分钟正补",Drill::LastHit10=>"转场前接线",Drill::ProtectLife=>"注意退路",Drill::NoFlag=>"—"
            };
            let mut row=json!({"number":i+1,"hero":store.guides().hero(&r.hero).map_or(r.hero.as_str(),|g|g.zh.as_str()),"patch":r.patch,"lane":lane,"drill":drill,"items":{}});
            if let Some(stats)=&r.stats{
                let fields=json!(stats);
                for key in ["five","ten","deaths"]{row[key]=fields[key].clone();}
                if stats.bkb_ready_at_death { row["bkb_ready_at_death"]=json!(true); }
                if stats.wand_ready_at_death { row["wand_ready_at_death"]=json!(true); }
                for (name,at) in &stats.items{
                    let title=names.get(name.as_str()).copied().unwrap_or(name);
                    row["items"][title]=json!(at);
                }
            }
            row
        }).collect()
    }

    pub(super) fn write_dashboard(&self, history: &Path, store: &MetaStore) -> anyhow::Result<()> {
        let output = history.with_file_name("growth-dashboard.html");
        anyhow::ensure!(output != history, "看板与档案路径重复");
        let data = serde_json::to_string(&self.dashboard_rows(store))?.replace('<', "\\u003c");
        let page = include_str!("../../../../../scripts/dashboard.html").replacen(
            "/*HISTORY*/[]",
            &data,
            1,
        );
        Self::write_private(&output, &page)
    }
}
