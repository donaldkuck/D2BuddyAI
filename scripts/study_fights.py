"""根据职业赛队伍事件，离线生成交战后的资源和视野案例，并按日期留出验证比赛。"""
from __future__ import annotations

import argparse
import json
import re
import urllib.parse
from datetime import date, datetime, timezone
from pathlib import Path

if __package__:
    from .sync_pro import ODOTA, ROOT, SLOTS, MAX_ROWS, fetch
else:
    from sync_pro import ODOTA, ROOT, SLOTS, MAX_ROWS, fetch

TOWER = re.compile(r"npc_dota_(goodguys|badguys)_tower(?:[123]_(?:top|mid|bot)|4)")
MIN_GAMES = 25


def query(start, end, leagues):
    ids = ",".join(str(int(i)) for i in sorted(leagues))
    return f"""SELECT m.match_id AS id,m.start_time AS start,m.leagueid,m.duration,
 m.radiant_score AS r,m.dire_score AS d,
 ARRAY(SELECT json_build_array(o->>'time',o->>'type',o->>'key',o->>'team')
 FROM unnest(m.objectives) o WHERE o->>'type' IN ('building_kill','CHAT_MESSAGE_ROSHAN_KILL')) AS objectives,
 json_agg(json_build_object('slot',p.player_slot,'hero',p.hero_id,
 'kills',ARRAY(SELECT (x->>'time')::int FROM unnest(p.kills_log) x),
 'wards',ARRAY(SELECT (x->>'time')::int FROM unnest(p.obs_log) x))
 ORDER BY p.player_slot) AS players
 FROM matches m JOIN leagues l USING(leagueid) JOIN player_matches p USING(match_id)
 WHERE m.start_time>={start} AND m.start_time<{end} AND m.duration>=900 AND m.game_mode=2
 AND m.radiant_win IS NOT NULL AND l.tier IN ('premium','professional') AND m.version IS NOT NULL
 AND m.leagueid IN ({ids})
 GROUP BY m.match_id ORDER BY m.start_time,m.match_id LIMIT {MAX_ROWS}"""


def extract(m):
    """每个事件只存一份。两列固定为天辉、夜魇。时刻和分数来自观察窗，结果只看之后一分钟。"""
    players = m["players"]
    if (len(players) != 10 or {p["slot"] for p in players} != SLOTS
            or len({p["hero"] for p in players}) != 10):
        return None
    kills, wards = [], [[], []]
    for p in players:
        side = p["slot"] // 128
        kills.extend((t, side) for t in p["kills"])
        wards[side].extend(p["wards"])
    if ([sum(i == j for _, i in kills) for j in range(2)] != [m["r"], m["d"]]
            or not kills or not m["objectives"] or not any(wards)):
        return None
    towers, roshan = [[], []], [[], []]
    for raw, kind, key, team in m["objectives"]:
        t = int(raw)
        if kind == "building_kill" and (tower := TOWER.fullmatch(key)):
            # 只知道哪方的塔倒下，包括反补和小兵拆塔。
            towers[int(tower[1] == "badguys")].append(t)
        elif kind == "CHAT_MESSAGE_ROSHAN_KILL":
            if team not in ("2", "3"):
                return None
            roshan[int(team) - 2].append(t)

    kills.sort()
    score = [0, 0]
    cases = []
    for index, (last, side) in enumerate(kills):
        score[side] += 1
        at = last + 16
        if at < 600 or at + 60 > m["duration"] or (cases and at < cases[-1]["at"] + 60):
            continue
        if index + 1 < len(kills) and kills[index + 1][0] <= at:
            continue
        burst = [0, 0]
        for t, team in reversed(kills[:index + 1]):
            if t <= last - 30:
                break
            burst[team] += 1
        if sum(burst) < 2:
            continue

        def count(events):
            return [sum(at < t <= at + 60 for t in times) for times in events]

        cases.append({"at": at, "score": score.copy(), "burst": burst, "towers_lost": count(towers),
                      "roshan": count(roshan), "wards": count(wards)})
    return {"id": m["id"], "start": m["start"], "duration": m["duration"], "cases": cases}


def split(rows, book, cutoff):
    if not book["from"] < cutoff <= book["until"] or len(rows) >= MAX_ROWS:
        raise ValueError("时间范围不符或返回结果可能被截断")
    allowed = {mid for roles in book["profiles"].values() for p in roles.values() for mid in p["matches"]}
    leagues = {l["id"] for l in book["leagues"]}
    train, validation, seen = [], [], set()
    for row in sorted(rows, key=lambda m: (m["start"], m["id"])):
        mid, start = row["id"], row["start"]
        if mid in seen:
            raise ValueError(f"比赛编号重复 {mid}")
        seen.add(mid)
        if (mid not in allowed or row["leagueid"] not in leagues
                or not book["from"] <= start < book["until"] or row["duration"] < 900):
            continue
        if (m := extract(row)) is None:
            continue
        if start + m["duration"] <= cutoff:
            train.append(m)
        elif start >= cutoff:
            validation.append(m)
    return train, validation


def observations(matches):
    """每场每阶段只取首次有明确击杀差的窗口。统一按多拿击杀的一方、另一方排列。"""
    for match in matches:
        seen = set()
        for case in match["cases"]:
            phase = 10 if case["at"] < 1200 else 20 if case["at"] < 2100 else 35
            r, d = case["burst"]
            if abs(r - d) < 2 or phase in seen:
                continue
            seen.add(phase)
            i = int(d > r)
            labels = [int(case[key][side] > 0) for key in ("towers_lost", "roshan", "wards")
                      for side in ((1 - i, i) if key == "towers_lost" else (i, 1 - i))]
            yield phase, labels


def selected(matches):
    """每场每阶段首次击杀差窗口和首次人头互换窗口，只用于复核和报告。"""
    for match in matches:
        seen_decisive, seen_trade = set(), set()
        for case in match["cases"]:
            phase = 10 if case["at"] < 1200 else 20 if case["at"] < 2100 else 35
            r, d = case["burst"]
            if r == d:
                if r + d < 2 or phase in seen_trade:
                    continue
                seen_trade.add(phase)
                yield phase, "trade", case
            elif abs(r - d) >= 2 and phase not in seen_decisive:
                seen_decisive.add(phase)
                yield phase, "decisive", case


def side_labels(case, side):
    return [int(case[key][side] > 0) for key in ("towers_lost", "roshan", "wards")]


def trade_sides(matches):
    """人头互换窗口按视角给出（掉塔、拿肉山、插眼）。"""
    for phase, kind, case in selected(matches):
        if kind == "trade":
            for side in (0, 1):
                yield phase, side_labels(case, side)


def all_sides(matches):
    """所有入选窗口按视角给出（掉塔、拿肉山、插眼）。"""
    for phase, kind, case in selected(matches):
        for side in (0, 1):
            yield phase, side_labels(case, side)


def report(matches):
    """打印入库样本的分阶段计数，便于与文档核对。"""
    for phase in (10, 20, 35):
        trades = [c for p, k, c in selected(matches) if p == phase and k == "trade"]
        sides = 2 * len(trades)
        tower = sum(side_labels(c, s)[0] for c in trades for s in (0, 1))
        roshan = sum(side_labels(c, s)[1] for c in trades for s in (0, 1))
        ward = sum(side_labels(c, s)[2] for c in trades for s in (0, 1))
        both = sum(1 for c in trades
                   if (c["towers_lost"][1] > 0 or c["roshan"][0] > 0)
                   and (c["towers_lost"][0] > 0 or c["roshan"][1] > 0))
        print(f"互换 {phase} 分钟 场={len(trades)} 视角={sides} 掉塔={tower} 肉山={roshan} 插眼={ward} 双方={both}")
        decisive = [c for p, k, c in selected(matches) if p == phase and k == "decisive"]
        loser = [1 - int(c["burst"][1] > c["burst"][0]) for c in decisive]
        own_tower = sum(int(c["towers_lost"][j] > 0) for c, j in zip(decisive, loser))
        enemy_tower = sum(int(c["towers_lost"][1 - j] > 0) for c, j in zip(decisive, loser))
        enemy_roshan = sum(int(c["roshan"][1 - j] > 0) for c, j in zip(decisive, loser))
        own_roshan = sum(int(c["roshan"][j] > 0) for c, j in zip(decisive, loser))
        print(f"少拿 {phase} 分钟 场={len(decisive)} 自己掉塔={own_tower} 拆到对面塔={enemy_tower} "
              f"对面拿肉山={enemy_roshan} 自己拿肉山={own_roshan}")


def evaluate_trade(train, validation):
    """在留出比赛的互换窗口上比较只看阶段和同时看互换窗口的频率估计。"""
    base, trade = {}, {}
    for phase in (10, 20, 35):
        rows = [v for p, v in all_sides(train) if p == phase]
        if rows:
            base[phase] = [sum(col) / len(rows) for col in zip(*rows)]
        rows = [v for p, v in trade_sides(train) if p == phase]
        if len(rows) >= 2 * MIN_GAMES:
            trade[phase] = [sum(col) / len(rows) for col in zip(*rows)]
    losses = [[0.0, 0.0] for _ in range(3)]
    n = 0
    for phase, values in trade_sides(validation):
        if phase not in trade or phase not in base:
            continue
        n += 1
        for j, value in enumerate(values):
            losses[j][0] += (base[phase][j] - value) ** 2
            losses[j][1] += (trade[phase][j] - value) ** 2
    if n:
        print(f"互换验证 {n} 个视角。只看阶段 → 互换窗口频率（Brier 越小越好）")
        for name, (b, m) in zip(("掉塔", "拿肉山", "插眼"), losses):
            print(f"{name} {b / n:.4f} → {m / n:.4f}")
    return n, losses


def evaluate(train, validation):
    """在相同测试事件上比较只看比赛阶段和同时区分击杀差方向的 Brier 分数。"""
    rates = {}
    for phase in (10, 20, 35):
        rows = [v for p, v in observations(train) if p == phase]
        if len(rows) >= MIN_GAMES:
            rates[phase] = [sum(col) / len(rows) for col in zip(*rows)]
    losses = [[0., 0.] for _ in range(3)]
    n = 0
    for phase, values in observations(validation):
        if phase not in rates:
            continue
        n += 1
        r = rates[phase]
        for j, value in enumerate(values):
            losses[j // 2][0] += ((r[j] + r[j ^ 1]) / 2 - value) ** 2
            losses[j // 2][1] += (r[j] - value) ** 2
    if n:
        print(f"验证 {n} 个窗口，两侧等权。Brier 分数越小越好，阶段基线 → 加入击杀差方向")
        for name, (base, model) in zip(("敌塔倒下", "击杀肉山", "放置侦查守卫"), losses):
            print(f"{name} {base / (2*n):.4f} → {model / (2*n):.4f}")
    return n, losses


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cutoff", type=date.fromisoformat, required=True, help="UTC 分割日，此日起只做验证")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    book = json.loads((ROOT / "data/pro_lanes.json").read_bytes())
    cutoff = int(datetime.combine(args.cutoff, datetime.min.time(), timezone.utc).timestamp())
    sql = query(book["from"], book["until"], [l["id"] for l in book["leagues"]])
    url = ODOTA + "/explorer?sql=" + urllib.parse.quote(sql)
    rows = fetch(url, args.offline, False)["rows"]
    train, valid = split(rows, book, cutoff)
    print(f"查询 {len(rows)} 场，入库 {len(train)} 场，{sum(len(m['cases']) for m in train)} 个窗口，验证 {len(valid)} 场")
    if len(train) < MIN_GAMES or not evaluate(train, valid)[0]:
        parser.error("缺少可用的入库或验证比赛，保留现有文件")
    report(train)
    evaluate_trade(train, valid)
    header = {"version": 1, "source": book["source"], "patch": book["patch"],
              "from": book["from"], "cutoff": cutoff}
    tmp = args.out.with_suffix(".tmp")
    with tmp.open("w", encoding="utf-8") as out:
        out.write(json.dumps(header)[:-1] + ',\n"matches": [\n')
        out.write(",\n".join(json.dumps(m, separators=(",", ":")) for m in train))
        out.write("\n]}\n")
    tmp.replace(args.out)


if __name__ == "__main__":
    main()
