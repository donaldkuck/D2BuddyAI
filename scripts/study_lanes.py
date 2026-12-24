"""把本地 .dem 的转线记录和职业对线库按比赛编号、英雄、路线关联。全程离线。"""
from __future__ import annotations

import argparse
import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def build(book, reports):
    if book["source"] != "OpenDota Explorer":
        raise ValueError("需要职业对线库")
    matches = {}
    for report in reports:
        mid = report["id"]
        if mid in matches:
            raise ValueError(f"同一场录像只能输入一次 {mid}")
        if report["mode"] != 2:
            continue
        matches[mid] = report["players"]

    groups = []
    for hero, roles in book["profiles"].items():
        for role, profile in roles.items():
            ids = profile["matches"]
            # 整组匹配，不能只挑胜局或只挑成功转线的录像。
            if len(set(ids)) < 10 or len(ids) != len(set(ids)) or len(ids) != profile["games"]:
                continue
            expected = role.split("_")[0]
            rows = []
            for mid in sorted(ids):
                player = matches.get(mid, {}).get(hero)
                if not player or player["lane"] != expected:
                    break
                rows.append({"id": mid, **player})
            else:
                groups.append({"hero": hero, "role": role, "matches": rows})
    if not groups:
        raise ValueError("没有完整覆盖的英雄和分工，未更新转线记录")
    return {"patch": book["patch"], "source": "Valve .dem", "version": 1, "groups": groups}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("replays", type=Path, nargs="+")
    parser.add_argument("--app", type=Path, default=ROOT / "target/release/d2buddy-ai")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    book = json.loads((ROOT / "data/pro_lanes.json").read_bytes())
    reports = (json.loads(subprocess.check_output([args.app, "--replay", path, "--study-lanes"]))
               for path in args.replays)
    result = build(book, reports)
    for group in result["groups"]:
        rows = group["matches"]
        visits = sum(r["first_other_sec"] is not None for r in rows)
        print(group["hero"], group["role"], f"{visits}/{len(rows)} 场到访别路")
    tmp = args.out.with_suffix(".tmp")
    tmp.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(args.out)


if __name__ == "__main__":
    main()
