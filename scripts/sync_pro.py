"""从指定赛事的 OpenDota 解析数据生成按英雄和对线分组的局内参考。

python3 scripts/sync_pro.py --until 2026-12-19
python3 scripts/sync_pro.py --until 2026-12-19 --offline
"""
from __future__ import annotations

import argparse
import hashlib
import json
import statistics
import urllib.parse
import urllib.request
from collections import Counter, defaultdict
from datetime import date, datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CACHE = ROOT / "scripts/.cache_stats/pro"
VALVE = "https://www.dota2.com/datafeed/patchnoteslist?language=english"
ODOTA = "https://api.opendota.com/api"
# 同时要求 OpenDota 标记 professional / premium。排除主播赛和其他未确认的联赛。
LEAGUES = {"7.42a": [19635, 19944, 20208, 20368, 20635]}
MIN_GAMES = 10
MAX_ROWS = 1000
SLOTS = {0, 1, 2, 3, 4, 128, 129, 130, 131, 132}


def fetch(url, offline, refresh):
    target = CACHE / (hashlib.sha256(url.encode()).hexdigest() + ".json")
    if target.exists() and not refresh:
        return json.loads(target.read_bytes())
    if offline:
        raise ValueError(f"离线缓存缺失 {target.name}")
    req = urllib.request.Request(url, headers={"User-Agent": "d2buddy-ai/sync_pro"})
    with urllib.request.urlopen(req, timeout=60) as response:
        data = json.load(response)
    if not data or data.get("error") or data.get("err"):
        raise ValueError(f"接口未返回有效数据 {str(data)[:180]}")
    CACHE.mkdir(exist_ok=True, parents=True)
    target.write_text(json.dumps(data), encoding="utf-8")
    return data


def window(patches, patch, until):
    start = next((p["patch_timestamp"] for p in patches if p["patch_number"] == patch), None)
    if not start:
        raise ValueError(f"Valve 补丁列表中缺少 {patch}")
    end = int(datetime.combine(until, datetime.min.time(), timezone.utc).timestamp())
    end = min([end] + [p["patch_timestamp"] for p in patches if p["patch_timestamp"] > start])
    if end <= start:
        raise ValueError("该补丁在所选截止日期之前没有样本窗口")
    return start, end


def query(start, end, leagues):
    # 只下载比赛编号、赛事、胜负和对线指标。不请求玩家账号、昵称、聊天或录像文件。
    ids = ",".join(str(int(i)) for i in sorted(leagues))
    return f"""SELECT m.match_id AS id, m.start_time AS start, m.leagueid, l.name, m.radiant_win,
 json_agg(json_build_object('hero',p.hero_id,'slot',p.player_slot,'lane',p.lane_role,
 'roam',p.is_roaming,'skills',p.ability_upgrades_arr[1:6],
 'lh5',p.lh_t[array_position(p.times,300)],'lh10',p.lh_t[array_position(p.times,600)],
 'buys',ARRAY(SELECT json_build_array((x->>'time')::int,x->>'key')
 FROM unnest(p.purchase_log) x WHERE (x->>'time')::int BETWEEN 0 AND 900
 AND x->>'key' NOT LIKE 'recipe_%')) ORDER BY p.player_slot) AS players
 FROM matches m JOIN leagues l USING(leagueid) JOIN player_matches p USING(match_id)
 WHERE m.start_time>={start} AND m.start_time<{end} AND m.duration>=900 AND m.game_mode=2
 AND m.radiant_win IS NOT NULL AND l.tier IN ('premium','professional') AND m.version IS NOT NULL
 AND m.leagueid IN ({ids})
 GROUP BY m.match_id, l.name ORDER BY m.match_id DESC LIMIT {MAX_ROWS}"""


def group(players, player):
    """分组按实际分路和同线补刀划分。没有选手申报的几号位。"""
    if player["roam"] is not False:
        return None
    lane = player["lane"]
    pair = [p for p in players if p["slot"] // 128 == player["slot"] // 128
            and p["lane"] == lane and p["roam"] is False]
    if lane == 2 and len(pair) == 1:
        return "mid"
    if lane not in (1, 3) or len(pair) != 2:
        return None
    other = next(p for p in pair if p["slot"] != player["slot"])
    diff = player["lh10"] - other["lh10"]
    if abs(diff) < 10:
        return None
    return ("safe" if lane == 1 else "off") + ("_core" if diff > 0 else "_support")


def top_skill(counts, games, valid):
    if counts:
        name, n = counts.most_common(1)[0]
        if name in valid and n / games >= 0.6:
            return {"name": name, "games": n}
    return None


def summarize(rows, role, hero, meta, skill_ids):
    first, twice, purchases = Counter(), Counter(), defaultdict(list)
    valid = {a["name"] for a in hero.get("abilities", []) if a.get("description")}
    for _, _, player in rows:
        skills = [skill_ids.get(str(i)) for i in player["skills"][:3]]
        first[skills[0]] += 1
        twice.update(name for name, n in Counter(skills).items() if n >= 2)
        seen = set()
        for second, item in sorted(player["buys"]):
            if (item in seen or not 0 <= second <= 900 or item not in meta["valid_items"]
                    or not (meta["items"].get(item, {}).get("components") or item in ("bottle", "blink"))):
                continue
            seen.add(item)
            purchases[item].append(second)
    n = len(rows)
    result = {
        "games": n,
        "wins": sum(won for _, won, _ in rows),
        "first": top_skill(first, n, valid),
        "twice_by_third": top_skill(twice, n, valid),
        "items": [],
        "matches": [mid for mid, _, _ in rows],
    }
    for key, values in sorted(purchases.items(), key=lambda p: (-len(p[1]), p[0])):
        if len(values) * 2 >= n:
            result["items"].append({"name": key, "games": len(values),
                                    "median_sec": int(statistics.median(values))})
    result["items"] = sorted(result["items"][:5], key=lambda p: p["median_sec"])
    if not role.endswith("_support"):
        for minute in (5, 10):
            values = sorted(p[f"lh{minute}"] for _, _, p in rows)
            result[f"lh{minute}"] = {"lower": values[(n - 1) // 4],
                                    "median": int(statistics.median(values))}
    return result


def build(rows, meta, heroes, skills, start, end, leagues):
    if len(rows) >= MAX_ROWS:
        raise ValueError("Explorer 可能截断了结果，请缩小样本窗口")
    groups, events, seen = defaultdict(list), Counter(), set()
    for match in rows:
        mid, players = match["id"], match["players"]
        if (mid in seen or not start <= match["start"] < end or match["leagueid"] not in leagues
                or not isinstance(match["radiant_win"], bool) or len(players) != 10
                or {p["slot"] for p in players} != SLOTS or len({p["hero"] for p in players}) != 10):
            continue
        if any(not p["skills"] or len(p["skills"]) < 3
               or not isinstance(p["lh5"], int) or not isinstance(p["lh10"], int)
               or not 0 <= p["lh5"] <= p["lh10"] or not p["buys"] for p in players):
            continue
        seen.add(mid)
        events[(match["leagueid"], match["name"].strip())] += 1
        for player in players:
            role = group(players, player)
            name = heroes.get(str(player["hero"]), {}).get("name")
            if role and name in meta["heroes"]:
                won = (player["slot"] < 128) == match["radiant_win"]
                groups[name, role].append((mid, won, player))

    profiles = {}
    for (name, role), samples in sorted(groups.items()):
        if len(samples) >= MIN_GAMES:
            profiles.setdefault(name, {})[role] = summarize(samples, role, meta["heroes"][name], meta, skills)
    if not profiles:
        raise ValueError("没有满足最低场次的分组，保留上一份文件")
    return {
        "patch": meta["patch_version"], "source": "OpenDota Explorer", "from": start, "until": end,
        "games": len(seen), "leagues": [{"id": i, "name": name, "games": n}
                                         for (i, name), n in sorted(events.items())],
        "profiles": profiles,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    today = datetime.now(timezone.utc).date()
    parser.add_argument("--until", type=date.fromisoformat, default=today, help="UTC 截止日，不含当天")
    parser.add_argument("--league", type=int, action="append", help="指定赛事编号，可重复，替换默认名单")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--offline", action="store_true", help="只使用本地缓存")
    mode.add_argument("--fresh", action="store_true", help="忽略所有缓存")
    parser.add_argument("--out", type=Path, default=ROOT / "data/pro_lanes.json")
    args = parser.parse_args()
    meta = json.loads((ROOT / "data/meta_current.json").read_bytes())
    patch = meta["patch_version"]
    leagues = args.league or LEAGUES.get(patch)
    if not leagues or args.until > today:
        parser.error("需要指定已确认的 --league 和不晚于今天的 --until")
    patches = fetch(VALVE, args.offline, not args.offline)["patches"]
    start, end = window(patches, patch, args.until)
    heroes = fetch(f"{ODOTA}/constants/heroes", args.offline, args.fresh)
    skills = fetch(f"{ODOTA}/constants/ability_ids", args.offline, args.fresh)
    url = f"{ODOTA}/explorer?sql=" + urllib.parse.quote(query(start, end, leagues))
    rows = fetch(url, args.offline, args.fresh)["rows"]
    result = build(rows, meta, heroes, skills, start, end, leagues)
    tmp = args.out.with_suffix(".tmp")
    tmp.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(args.out)
    count = sum(len(roles) for roles in result["profiles"].values())
    print(f'{patch} {result["games"]} matches, {len(result["profiles"])} heroes, {count} groups')


if __name__ == "__main__":
    main()
