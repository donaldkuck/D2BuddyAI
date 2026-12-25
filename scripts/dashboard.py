"""Generate a private, offline dashboard snapshot from the coach's TOML history."""
import argparse
import json
import os
from pathlib import Path
import tempfile
import tomllib
import webbrowser

ROOT = Path(__file__).resolve().parents[1]
LANES = dict(safe_core="一号位", mid="中单", off_core="三号位",
             off_support="四号位", safe_support="五号位")
DRILLS = dict(ProtectLife="注意退路", LastHit5="前五分钟正补",
              LastHit10="转场前接线", NoFlag="—")


def load_games(path):
    if not path.exists():
        return []
    history = tomllib.loads(path.read_text(encoding="utf-8"))
    games = history.get("games")
    if history.get("version") not in (1, 2, 3) or not isinstance(games, list) or len(games)>500:
        raise ValueError("不支持的练习档案")
    heroes = json.loads((ROOT/"data/hero_guides.json").read_text(encoding="utf-8"))["heroes"]
    names = {}
    for line in (ROOT/"data/item_names.tsv").read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            key, title, *_ = line.split("\t")
            names[key] = title
    rows = []
    for number, game in enumerate(games, 1):
        stats = game.get("stats", {})
        items = stats.get("items", {})
        counts = {k: stats.get(k) for k in ("five", "ten", "deaths")}
        if any(n is not None and (type(n) is not int or n < 0) for n in counts.values()):
            raise ValueError(f"第 {number} 条记录的补刀或阵亡次数无效")
        if any(type(t) is not int or not 0 <= t <= 900 for t in items.values()):
            raise ValueError(f"第 {number} 条记录的装备时间无效")
        for flag in ("bkb_ready_at_death", "wand_ready_at_death"):
            if type(stats.get(flag, False)) is not bool:
                raise ValueError(f"第 {number} 条记录的装备可用标记无效")
            if stats.get(flag):
                counts[flag] = True
        key = game["hero"]
        rows.append(dict(number=number, patch=game["patch"], lane=LANES[game["lane"]],
                         hero=heroes.get(key, {}).get("zh", key), drill=DRILLS[game["drill"]],
                         items={names.get(k,k):t for k,t in items.items()}, **counts))
    return rows


def build(path, output):
    rows = load_games(path)
    template = (ROOT/"scripts/dashboard.html").read_text(encoding="utf-8")
    data = json.dumps(rows, ensure_ascii=False).replace("<", r"\u003c")
    page = template.replace("/*HISTORY*/[]", data)
    with tempfile.NamedTemporaryFile(dir=output.parent, mode="w", encoding="utf-8", delete=False) as f:
        f.write(page)
    os.replace(f.name, output)
    return len(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--history", type=Path)
    parser.add_argument("--open", action="store_true")
    args = parser.parse_args()
    config = ROOT/"config.toml"
    output = ROOT/"growth-dashboard.html"
    try:
        path = args.history
        if path is None:
            cfg = tomllib.loads(config.read_text(encoding="utf-8")) if config.exists() else {}
            path = ROOT/(cfg.get("practice_path") or "practice.toml")
        if path.resolve() == output.resolve():
            raise ValueError("输入和输出不能使用同一文件")
        count = build(path, output)
    except (ValueError, OSError, TypeError, KeyError, AttributeError) as exc:
        parser.exit(1, f"生成失败，未更新看板。{exc}\n")
    print(f"{count} 条记录 · {output}")
    if args.open:
        webbrowser.open(output.as_uri())


if __name__ == "__main__":
    main()
