#!/usr/bin/env python3
"""d2buddy-meta 知识库同步脚本：从官方游戏常量生成 meta_current.json。

数据源：OpenDota 的 dotaconstants（由官方游戏文件解析维护，机器可读的
当前版本常量）：
  https://raw.githubusercontent.com/odota/dotaconstants/master/build/{heroes,items,abilities}.json
- heroes.json：128 名英雄的基础属性（主属性/成长/攻防/移速等）
- items.json：装备的价格、合成组件、属性行（attrib 的 display 模板）、
  主动/被动技能说明
- abilities.json：技能说明、冷却与耗蓝（按等级数组）、伤害类型等

生成规则：
- 装备明细保留有标价的物品和免费眼。推荐白名单另行排除不可购买和已废弃的条目。
- 英雄 abilities 按常量名前缀（短名_）归集，过滤天赋/空技能；
  `ultimate` 为启发式（首级冷却 ≥50s），源数据没有大招字段。
- 已有手工策展字段（tier/win_rate/recent_change/出装/克制/打法笔记/
  中文显示名/分路）以现有 meta_current.json 为 overlay 保留，不覆盖。

用法：
  python3 scripts/sync_meta.py              # 联网拉取并生成 data/meta_current.json
  python3 scripts/sync_meta.py --from-dir DIR   # 用本地已下载的三份 JSON 生成（离线）
  python3 scripts/sync_meta.py --check      # 只校验现有 meta_current.json 一致性
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "data" / "meta_current.json"
CONSTANTS_BASE = "https://raw.githubusercontent.com/odota/dotaconstants/master/build"
DEFAULT_CONSTANTS = {
    # 7.38+ 规则：折磨者首刷 15:00；赏金符 0:00 起每 4 分钟；智慧之龛 7:00 起每 7 分钟
    # （wisdom_rune_interval_sec 为旧键名兼容，语义为智慧之龛间隔）。
    "tormentor_spawn_sec": 900,
    "bounty_rune_interval_sec": 240,
    "wisdom_rune_interval_sec": 420,
}
# 包内已有、但手工策展里没有官方字段的英雄也保留这些 overlay 字段（缺省补空）。
OVERLAY_LIST_FIELDS = ["primary_roles", "counters", "good_against"]
OVERLAY_TEXT_FIELDS = ["display_name", "recent_change", "playstyle_notes"]

# dotaconstants 的 cost 也包含掉落物和过期物品的内部估值。按 7.42a 游戏文件
# scripts/npc/items.txt 核对，更新版本时复查这部分。保留明细供识别已持有物品。
NON_SHOP_ITEMS = {
    # ItemPurchasable = 0 或 IsObsolete = 1
    "aghanims_shard_roshan", "angels_demise", "cheese", "cornucopia", "courier",
    "eternal_shroud", "flying_courier", "helm_of_the_overlord", "javelin",
    "necronomicon", "necronomicon_2", "necronomicon_3", "pocket_roshan",
    "refresher_shard", "royale_with_cheese", "stout_shield", "tango_single",
    "tome_of_knowledge", "trident", "ultimate_scepter_roshan", "ward_dispenser",
    "wraith_pact",
    # 当前客户端已无此条目
    "diffusal_blade_2",
}


def fetch_json(url: str):
    with urllib.request.urlopen(url, timeout=60) as resp:
        return json.loads(resp.read().decode("utf-8"))


def to_str_list(value) -> list[str]:
    if value is None or isinstance(value, bool):
        return []
    if isinstance(value, list):
        return [str(v) for v in value]
    return [str(value)]


def render_attributes(attrib) -> list[str]:
    lines = []
    for a in attrib or []:
        display = a.get("display")
        if not display:
            continue
        v = a.get("value")
        rendered = "/".join(str(x) for x in v) if isinstance(v, list) else "" if v is None else str(v)
        lines.append(display.replace("{value}", rendered))
    return lines


def build_items(raw_items: dict) -> dict:
    items = {}
    for key in sorted(raw_items):
        if key.startswith("recipe_"):
            continue
        v = raw_items[key]
        cost = v.get("cost")
        # 假眼等免费消耗品在常量里 cost=0，但确实可购买、教练需要能推荐。
        free_ward = key in {"ward_observer", "ward_sentry", "ward_dispenser"}
        if not free_ward and (not isinstance(cost, (int, float)) or cost <= 0):
            continue
        if not v.get("dname"):
            continue
        items[key] = {
            "display_name": v["dname"],
            "cost": int(cost),
            "components": [str(c) for c in (v.get("components") or [])],
            "attributes": render_attributes(v.get("attrib")),
            "abilities": [
                {
                    "type": str(a.get("type", "")),
                    "title": str(a.get("title", "")),
                    "description": str(a.get("description", "")),
                }
                for a in (v.get("abilities") or [])
                if isinstance(a, dict)
            ],
        }
    return items


def build_hero_abilities(short_name: str, raw_abilities: dict) -> list[dict]:
    out = []
    # 沙王的单位代号为 sand_king，Valve 的技能代号使用 sandking_ 前缀。
    prefix = ("sandking" if short_name == "sand_king" else short_name) + "_"
    for key, ab in raw_abilities.items():
        if not key.startswith(prefix):
            continue
        if "talent" in key or "empty" in key:
            continue
        dname = ab.get("dname")
        if not dname:
            continue
        cds = to_str_list(ab.get("cd"))
        ultimate = False
        if cds:
            try:
                ultimate = float(cds[0]) >= 50.0
            except ValueError:
                ultimate = False
        dmg = ab.get("dmg_type") or ""
        if isinstance(dmg, list):
            dmg = "/".join(str(x) for x in dmg)
        out.append(
            {
                "name": key,
                "display_name": dname,
                "ultimate": ultimate,
                "damage_type": str(dmg),
                "cooldowns": cds,
                "mana_costs": to_str_list(ab.get("mc")),
                "description": str(ab.get("desc") or ""),
            }
        )
    return out


def build_meta(constants: dict, existing: dict) -> dict:
    items = build_items(constants["items"])
    overlay_heroes = existing.get("heroes") or {}
    heroes = {}
    # 按英雄 id 数值序遍历，保证输出稳定。
    for _hid, hv in sorted(constants["heroes"].items(), key=lambda kv: int(kv[0]) if kv[0].isdigit() else 0):
        name = hv.get("name") or ""
        if not name.startswith("npc_dota_hero_"):
            continue
        short = name[len("npc_dota_hero_"):]
        overlay = overlay_heroes.get(name) or {}
        entry = {
            "display_name": overlay.get("display_name") or hv.get("localized_name") or short,
            "primary_roles": overlay.get("primary_roles") or hv.get("roles") or [],
            "tier": overlay.get("tier"),
            "win_rate": overlay.get("win_rate"),
            "recent_change": overlay.get("recent_change") or "",
            "timing_benchmarks": overlay.get("timing_benchmarks") or {},
            "item_progression": overlay.get("item_progression")
            or {"early": [], "core": [], "situational": []},
            "counters": overlay.get("counters") or [],
            "good_against": overlay.get("good_against") or [],
            "playstyle_notes": overlay.get("playstyle_notes") or "",
            # 动态统计字段由 sync_stats.py 维护，静态同步时原样保留不覆盖。
            "stats": overlay.get("stats"),
            "attributes": {
                "primary_attr": hv.get("primary_attr") or "",
                "strength_base": hv.get("base_str") or 0,
                "agility_base": hv.get("base_agi") or 0,
                "intelligence_base": hv.get("base_int") or 0,
                "strength_gain": hv.get("str_gain") or 0,
                "agility_gain": hv.get("agi_gain") or 0,
                "intelligence_gain": hv.get("int_gain") or 0,
                "base_health": hv.get("base_health") or 0,
                "base_mana": hv.get("base_mana") or 0,
                "base_armor": hv.get("base_armor") or 0,
                "base_attack_min": hv.get("base_attack_min") or 0,
                "base_attack_max": hv.get("base_attack_max") or 0,
                "attack_range": hv.get("attack_range") or 0,
                "move_speed": hv.get("move_speed") or 0,
                "projectile_speed": hv.get("projectile_speed") or 0,
            },
            "abilities": build_hero_abilities(short, constants["abilities"]),
        }
        if overlay.get("skill_notes"):
            entry["skill_notes"] = overlay["skill_notes"]
        heroes[name] = entry
    return {
        "patch_version": existing.get("patch_version") or "unknown",
        "updated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "global_constants": {
            **DEFAULT_CONSTANTS,
            **(existing.get("global_constants") or {}),
        },
        "valid_items": sorted(items.keys() - NON_SHOP_ITEMS),
        "heroes": heroes,
        "items": items,
        # 动态统计（sync_stats.py 维护）原样保留。
        "matchups": existing.get("matchups") or {},
        "synergies": existing.get("synergies") or {},
        "stats_generated_at": existing.get("stats_generated_at"),
        "stats_source": existing.get("stats_source"),
    }


def check_meta(meta: dict) -> list[str]:
    errors: list[str] = []
    valid = set(meta.get("valid_items", []))
    if not valid:
        errors.append("valid_items 为空")
    if invalid := valid & NON_SHOP_ITEMS:
        errors.append(f"valid_items 含不可购买或已废弃物品 {sorted(invalid)}")
    items_map = meta.get("items") or {}
    if items_map:
        for name in valid:
            if name not in items_map:
                errors.append(f"valid_items 中的 {name} 不在 items 明细表中")
        if len(items_map) < 100:
            errors.append(f"items 明细表过小（{len(items_map)} 条），疑似未完整同步")
    heroes = meta.get("heroes") or {}
    if len(heroes) < 100:
        errors.append(f"heroes 过少（{len(heroes)} 名），疑似未完整同步")
    for hero, entry in heroes.items():
        if not entry.get("abilities"):
            errors.append(f"{hero}: 缺少技能，检查单位名称与技能前缀")
        notes = entry.get("skill_notes")
        if notes and notes.get("patch") == meta.get("patch_version"):
            known = {a["name"] for a in entry.get("abilities", []) if a.get("description")}
            for skill, tip in notes.get("tips", {}).items():
                if skill not in known or not tip.strip():
                    errors.append(f"{hero}: 技能笔记 {skill} 缺少对应机制或指导内容")
        prog = entry.get("item_progression") or {}
        for bucket in ("early", "core", "situational"):
            for item in prog.get(bucket, []):
                if item not in valid:
                    errors.append(f"{hero}: {bucket} 装备 {item} 不在 valid_items 白名单")
    return errors


def load_existing(path: Path) -> dict:
    if path.exists():
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except Exception:
            return {}
    return {}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="只校验现有 meta_current.json")
    parser.add_argument("--from-dir", type=Path, help="从本地目录读 heroes/items/abilities.json（离线）")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = parser.parse_args()

    if args.check:
        meta = load_existing(args.out)
        if not meta:
            print(f"文件不存在或不可读: {args.out}", file=sys.stderr)
            return 1
        errors = check_meta(meta)
        print(
            f"patch={meta.get('patch_version')} heroes={len(meta.get('heroes', {}))} "
            f"items={len(meta.get('items', {}))} valid_items={len(meta.get('valid_items', []))} "
            f"updated_at={meta.get('updated_at')}"
        )
        if errors:
            print("校验失败:", file=sys.stderr)
            for e in errors:
                print(f"  - {e}", file=sys.stderr)
            return 1
        print("校验通过：白名单/明细表/英雄条目一致")
        return 0

    if args.from_dir:
        constants = {
            name: json.loads((args.from_dir / f"{name}.json").read_text(encoding="utf-8"))
            for name in ("heroes", "items", "abilities")
        }
    else:
        constants = {
            name: fetch_json(f"{CONSTANTS_BASE}/{name}.json")
            for name in ("heroes", "items", "abilities")
        }
    existing = load_existing(args.out)
    meta = build_meta(constants, existing)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(
        f"generated {args.out}: patch={meta['patch_version']} heroes={len(meta['heroes'])} "
        f"items={len(meta['items'])} valid_items={len(meta['valid_items'])}"
    )
    errors = check_meta(meta)
    if errors:
        print("生成后校验失败:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1
    print("生成后校验通过")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
