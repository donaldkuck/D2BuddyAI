#!/usr/bin/env python3
"""动态统计同步：OpenDota API -> 并入 data/meta_current.json。

静态数据（属性/技能/装备）由 sync_meta.py 维护；本脚本补齐随对局变化的统计：
- heroStats：各英雄总体/分段/职业胜率与出场量（OpenDota 近期公共匹配口径，窗口以官方为准）
- benchmarks：各英雄总体中位水平（金钱/分、经验/分、英雄伤害/分等）
- durations：时长分桶胜率（前期/中期/后期强弱曲线）
- heroes/{id}/matchups：对抗矩阵（该英雄对每个对手的场次/胜场/advantage）
- Explorer 一次聚合查询：同队组合胜率（解析比赛子集、近 90 天、>=20 场）

数据全部来自 OpenDota 公开接口，原始响应缓存在 scripts/.cache_stats/
（已 gitignore），网络失败/限流时重跑可续。可用环境变量 ODOTA_API_KEY
提高配额（请求头 x-api-key）。统计只是样本估计：matchups 每对仅数十场，
prompt 侧已按场次门槛使用，synergies 为解析子集口径与公共匹配略有差异。

用法：
  python3 scripts/sync_stats.py                  # 拉取并合并进 meta_current.json
  python3 scripts/sync_stats.py --fresh          # 忽略缓存重新拉取
  python3 scripts/sync_stats.py --limit-heroes 5 # 只测前 5 个英雄（调试）
"""

from __future__ import annotations

import argparse
import json
import os
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CACHE_DIR = ROOT / "scripts" / ".cache_stats"
API_BASE = "https://api.opendota.com/api"
BENCHMARK_METRICS = [
    "gold_per_min",
    "xp_per_min",
    "hero_damage_per_min",
    "kills_per_min",
    "deaths_per_min",
    "assists_per_min",
    "last_hits_per_min",
    "tower_damage_per_min",
]


def fetch_json(url: str, cache_name: str, fresh: bool):
    cache_path = CACHE_DIR / f"{cache_name}.json"
    if cache_path.exists() and not fresh:
        return json.loads(cache_path.read_text(encoding="utf-8"))
    headers = {"User-Agent": "d2buddy-ai/sync_stats"}
    api_key = os.environ.get("ODOTA_API_KEY")
    if api_key:
        headers["x-api-key"] = api_key
    last_err = None
    for attempt, sleep_s in enumerate([0, 2, 5, 10, 20, 40]):
        if sleep_s:
            time.sleep(sleep_s)
        try:
            req = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(req, timeout=60) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            CACHE_DIR.mkdir(parents=True, exist_ok=True)
            cache_path.write_text(json.dumps(data), encoding="utf-8")
            time.sleep(0.12)  # 出口节流
            return data
        except urllib.error.HTTPError as e:
            last_err = e
            if e.code not in (429, 500, 502, 503, 504) or attempt == 5:
                raise
        except Exception as e:  # 网络瞬断等：与限流同样退避重试
            last_err = e
            if attempt == 5:
                raise
    raise RuntimeError(f"fetch failed {url}: {last_err}")


def median_benchmark(bench_result: dict, metric: str):
    series = bench_result.get(metric) or []
    for entry in series:
        if abs(float(entry.get("percentile", -1)) - 0.5) < 1e-9:
            return entry.get("value")
    return None


def duration_rates(durations: list) -> dict:
    buckets = {"early": [0, 0], "mid": [0, 0], "late": [0, 0]}  # [games, wins]
    for row in durations or []:
        b = row.get("duration_bin", 0)
        key = "early" if b < 1500 else "mid" if b < 2700 else "late"
        buckets[key][0] += int(row.get("games_played") or 0)
        buckets[key][1] += int(row.get("wins") or 0)
    return {
        k: (round(w / g, 4) if g else None) for k, (g, w) in buckets.items()
    }


def explorer_rows(sql: str, cache_name: str, fresh: bool) -> list:
    """Explorer 查询，返回 rows；分钟限流时等待 65 秒重试（最多 3 次）。
    Explorer 错误以 HTTP 200 + {"error": ...} 形式返回，需单独检查而非当数据缓存。"""
    cache_path = CACHE_DIR / f"{cache_name}.json"
    if cache_path.exists() and not fresh:
        try:
            cached = json.loads(cache_path.read_text(encoding="utf-8"))
            if isinstance(cached, dict) and cached.get("rows") is not None:
                return cached["rows"]
        except Exception:
            pass
    url = f"{API_BASE}/explorer?sql=" + urllib.parse.quote(sql)
    for attempt in range(3):
        try:
            data = fetch_json(url, cache_name, True)
        except Exception as e:
            print(f"[warn] explorer query failed: {e}", file=sys.stderr)
            return []
        if isinstance(data, dict) and data.get("rows") is not None:
            return data["rows"]
        err = data.get("error") if isinstance(data, dict) else str(data)[:120]
        print(f"[warn] explorer attempt {attempt + 1} error: {err}", file=sys.stderr)
        if attempt < 2:
            time.sleep(65)  # 分钟限流窗口
    return []


def fetch_synergies(fresh: bool) -> dict:
    """Explorer 一次聚合：近 90 天同队组合（解析比赛子集，>=20 场）。"""
    window_start = int(time.time()) - 90 * 86400
    cache_name = f"synergy_{window_start // 86400}"
    sql = (
        "SELECT a.hero_id AS h1, b.hero_id AS h2, count(*) AS games, "
        "sum(CASE WHEN (a.player_slot<128)=m.radiant_win THEN 1 ELSE 0 END) AS wins "
        "FROM player_matches a "
        "JOIN player_matches b ON b.match_id=a.match_id AND b.player_slot>a.player_slot "
        "JOIN matches m ON m.match_id=a.match_id "
        f"WHERE (a.player_slot<128)=(b.player_slot<128) "
        f"AND m.start_time >= {window_start} AND m.duration>900 "
        "GROUP BY 1,2 HAVING count(*)>=20 ORDER BY games DESC LIMIT 2000"
    )
    rows = explorer_rows(sql, cache_name, fresh)
    if not rows:
        return {}
    return {"_rows": rows, "_window_start": window_start}


def fetch_lane_stats(fresh: bool) -> list:
    """Explorer 一次聚合：按英雄的 lane_role 分布（近 90 天，>=30 场）。
    lane_role: 1 安全路 / 2 中路 / 3 劣单路 / 4 打野 / 5 游走（解析子集口径）。"""
    window_start = int(time.time()) - 90 * 86400
    cache_name = f"lane_{window_start // 86400}"
    sql = (
        "SELECT a.hero_id AS hero_id, a.lane_role AS lane_role, count(*) AS games, "
        "sum(CASE WHEN (a.player_slot<128)=m.radiant_win THEN 1 ELSE 0 END) AS wins "
        "FROM player_matches a JOIN matches m ON m.match_id=a.match_id "
        f"WHERE m.start_time >= {window_start} AND m.duration>600 "
        "AND a.lane_role BETWEEN 1 AND 5 "
        "GROUP BY 1,2 HAVING count(*)>=30"
    )
    return explorer_rows(sql, cache_name, fresh)


def short_name(npc_name: str) -> str:
    return npc_name.removeprefix("npc_dota_hero_")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fresh", action="store_true", help="忽略本地缓存重新拉取")
    parser.add_argument("--limit-heroes", type=int, default=None, help="只处理前 N 个英雄（调试）")
    parser.add_argument("--min-matchup-games", type=int, default=30)
    parser.add_argument("--out", type=Path, default=ROOT / "data" / "meta_current.json")
    args = parser.parse_args()

    if not args.out.exists():
        print(f"meta 文件不存在: {args.out}（先运行 sync_meta.py 生成静态数据）", file=sys.stderr)
        return 1
    meta = json.loads(args.out.read_text(encoding="utf-8"))
    heroes_meta = meta.get("heroes") or {}

    print("fetching heroStats ...")
    hero_stats_list = fetch_json(f"{API_BASE}/heroStats", "heroStats", args.fresh)
    if not isinstance(hero_stats_list, list) or not hero_stats_list:
        print("heroStats 返回异常，终止", file=sys.stderr)
        return 1
    id_to_name = {int(h["id"]): h["name"] for h in hero_stats_list if h.get("name")}

    # item id -> 内部短名（itemPopularity 接口用数字 id，需要常量表映射）。
    try:
        const_items = fetch_json(
            "https://raw.githubusercontent.com/odota/dotaconstants/master/build/items.json",
            "constants_items",
            args.fresh,
        )
        id_to_item = {
            int(v["id"]): k
            for k, v in const_items.items()
            if isinstance(v, dict) and v.get("id")
        }
    except Exception as e:
        print(f"[warn] constants items fetch failed, itemPopularity will be skipped: {e}", file=sys.stderr)
        id_to_item = {}

    entries = hero_stats_list
    if args.limit_heroes:
        entries = entries[: args.limit_heroes]

    matchups: dict = {}
    updated = 0
    for i, hs in enumerate(entries):
        npc = hs.get("name") or ""
        hero_id = int(hs.get("id") or 0)
        if npc not in heroes_meta or not hero_id:
            continue
        stats = {}
        pub_pick = int(hs.get("pub_pick") or 0)
        pub_win = int(hs.get("pub_win") or 0)
        stats["win_rate"] = round(pub_win / pub_pick, 4) if pub_pick else None
        stats["pub_pick"] = pub_pick
        pro_pick = int(hs.get("pro_pick") or 0)
        stats["pro_pick"] = pro_pick
        stats["pro_win_rate"] = (
            round(int(hs.get("pro_win") or 0) / pro_pick, 4) if pro_pick else None
        )
        brackets = []
        for b in range(1, 9):
            pick = int(hs.get(f"{b}_pick") or 0)
            win = int(hs.get(f"{b}_win") or 0)
            brackets.append(round(win / pick, 4) if pick else 0.0)
        stats["bracket_win_rates"] = brackets
        # 快速模式专属胜率（Turbo 节奏完全不同，不能用常规局胜率代替）。
        turbo_pick = int(hs.get("turbo_picks") or 0)
        stats["turbo_pick"] = turbo_pick
        stats["turbo_win_rate"] = (
            round(int(hs.get("turbo_wins") or 0) / turbo_pick, 4) if turbo_pick else None
        )

        # benchmarks（仅按英雄查询，不区分段位和游戏分钟）
        try:
            bench = fetch_json(
                f"{API_BASE}/benchmarks?hero_id={hero_id}",
                f"benchmark_{hero_id}",
                args.fresh,
            )
            result = bench.get("result") or {}
            stats["benchmarks"] = {
                m: median_benchmark(result, m)
                for m in BENCHMARK_METRICS
                if median_benchmark(result, m) is not None
            }
        except Exception as e:
            print(f"[warn] benchmarks hero {hero_id} failed: {e}", file=sys.stderr)
            stats["benchmarks"] = {}

        # 时长分桶胜率
        try:
            durations = fetch_json(
                f"{API_BASE}/heroes/{hero_id}/durations",
                f"durations_{hero_id}",
                args.fresh,
            )
            stats["duration_win_rates"] = duration_rates(durations if isinstance(durations, list) else [])
        except Exception as e:
            print(f"[warn] durations hero {hero_id} failed: {e}", file=sys.stderr)
            stats["duration_win_rates"] = {}

        # 分阶段热门装备（购买热度计数，不是单件胜率；按阶段取前 5 件、至少 15 场样本）
        try:
            pops = fetch_json(
                f"{API_BASE}/heroes/{hero_id}/itemPopularity",
                f"itempop_{hero_id}",
                args.fresh,
            )
            item_list = []
            if isinstance(pops, dict) and id_to_item:
                for src_key, stage in (
                    ("start_game_items", "start"),
                    ("early_game_items", "early"),
                    ("mid_game_items", "mid"),
                    ("late_game_items", "late"),
                ):
                    stage_map = pops.get(src_key) or {}
                    ranked = sorted(stage_map.items(), key=lambda kv: -int(kv[1]))
                    taken = 0
                    for item_id_str, count in ranked:
                        if int(count) < 15 or taken >= 5:
                            break
                        short = id_to_item.get(int(item_id_str))
                        if not short:
                            continue
                        item_list.append(
                            {"item": short, "stage": stage, "games": int(count)}
                        )
                        taken += 1
            stats["item_popularity"] = item_list
        except Exception as e:
            print(f"[warn] itemPopularity hero {hero_id} failed: {e}", file=sys.stderr)
            stats["item_popularity"] = []

        heroes_meta[npc]["stats"] = stats
        updated += 1

        # 对抗矩阵（该英雄视角）
        try:
            mus = fetch_json(
                f"{API_BASE}/heroes/{hero_id}/matchups",
                f"matchups_{hero_id}",
                args.fresh,
            )
            if isinstance(mus, list):
                for row in mus:
                    games = int(row.get("games_played") or 0)
                    if games < args.min_matchup_games:
                        continue
                    against_name = id_to_name.get(int(row.get("hero_id") or 0))
                    if not against_name:
                        continue
                    wins = int(row.get("wins") or 0)
                    key = f"{short_name(npc)}>{short_name(against_name)}"
                    matchups[key] = {
                        "games": games,
                        "wins": wins,
                        "win_rate": round(wins / games, 4) if games else 0.0,
                        "advantage": row.get("advantage"),
                    }
        except Exception as e:
            print(f"[warn] matchups hero {hero_id} failed: {e}", file=sys.stderr)

        if (i + 1) % 32 == 0:
            print(f"  ... {i + 1}/{len(entries)} heroes, matchups so far {len(matchups)}")

    # 同队组合（Explorer 一次聚合）
    synergies: dict = {}
    syn = fetch_synergies(args.fresh)
    for row in syn.get("_rows", []):
        n1 = id_to_name.get(int(row.get("h1") or 0))
        n2 = id_to_name.get(int(row.get("h2") or 0))
        if not n1 or not n2:
            continue
        lo, hi = sorted([short_name(n1), short_name(n2)])
        games = int(row.get("games") or 0)
        wins = int(row.get("wins") or 0)
        synergies[f"{lo}+{hi}"] = {
            "games": games,
            "wins": wins,
            "win_rate": round(wins / games, 4) if games else 0.0,
        }

    # 分路分布合并进各英雄 stats（按场次降序，prompt 取前几条）。
    lane_heroes = set()
    for row in fetch_lane_stats(args.fresh):
        npc_name = id_to_name.get(int(row.get("hero_id") or 0))
        entry = heroes_meta.get(npc_name) if npc_name else None
        stats_obj = (entry or {}).get("stats")
        if stats_obj is None:
            continue
        games = int(row.get("games") or 0)
        wins = int(row.get("wins") or 0)
        stats_obj.setdefault("lane_stats", []).append(
            {
                "lane_role": int(row.get("lane_role") or 0),
                "games": games,
                "win_rate": round(wins / games, 4) if games else 0.0,
            }
        )
        lane_heroes.add(npc_name)
    for entry in heroes_meta.values():
        st = entry.get("stats") or {}
        if st.get("lane_stats"):
            st["lane_stats"].sort(key=lambda x: -x["games"])

    meta["heroes"] = heroes_meta
    meta["matchups"] = matchups
    meta["synergies"] = synergies
    meta["stats_generated_at"] = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    meta["stats_source"] = (
        "OpenDota API heroStats/benchmarks/durations/matchups + Explorer synergy "
        "(parsed matches, ~90d)"
    )
    args.out.write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(
        f"done: heroes_with_stats={updated} matchups={len(matchups)} "
        f"synergies={len(synergies)} lane_heroes={len(lane_heroes)} -> {args.out}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
