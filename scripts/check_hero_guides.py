#!/usr/bin/env python3
"""检查本地英雄教学。可选对照 Valve 简中公开数据，脚本不会改写项目资料。"""

import argparse
import json
import re
import time
from pathlib import Path
from urllib.request import urlopen

DATA = Path(__file__).resolve().parents[1] / "data"
FEED = "https://www.dota2.com/datafeed/"


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def check(ok, message):
    if not ok:
        raise ValueError(message)


def valve(directory, filename, endpoint, fetch):
    path = directory / filename
    if fetch:
        time.sleep(0.25)
        with urlopen(FEED + endpoint, timeout=20) as response:
            body = response.read()
        heroes = json.loads(body)["result"]["data"]["heroes"]
        check(heroes, f"Valve 返回空列表 {filename}")
        directory.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
        return heroes
    return read(path)["result"]["data"]["heroes"]


def audit(book, meta, directory=None, fetch=False):
    entries = book["heroes"]
    check(book["source"] == FEED + "herodata", "技能来源不符")
    check(book["patch"] == meta["patch_version"], "请复核新版本的技能和对线建议")
    check(entries and entries.keys() == meta["heroes"].keys(), "教学覆盖与本地英雄表不符")
    if directory:
        roster = valve(directory, "names.json", "herolist?language=schinese", fetch)
        names = {h["name"]: h for h in roster}
        check(entries.keys() == names.keys(), "Valve 英雄列表有变动")

    count = 0
    for key, hero in entries.items():
        check(re.fullmatch(r"npc_dota_hero_[a-z0-9_]+", key), f"不合法的英雄标识 {key}")
        abilities = {a["name"] for a in meta["heroes"][key]["abilities"]}
        check(any(not a.get("ultimate") for a in hero["skills"]), f"{key} 缺少普通技能教学")
        if directory:
            row = names[key]
            check((hero["id"], hero["zh"], hero["en"]) ==
                  (row["id"], row["name_loc"], row["name_english_loc"]), f"英雄名称或编号变化 {key}")
            endpoint = f"herodata?language=schinese&hero_id={int(row['id'])}"
            detail, = valve(directory, key.removeprefix("npc_dota_hero_") + ".json", endpoint, fetch)
            check(detail["name"] == key and detail["id"] == hero["id"], f"英雄详情不符 {key}")
            details = {a["name"]: a for a in detail["abilities"]}
        for skill in hero["skills"]:
            name = skill["ability"]
            check(name in abilities, f"{key} 的本地技能不含 {name}")
            if directory:
                move = details[name]
                check(move["name_loc"] == skill["title"] and move["desc_loc"].strip(),
                      f"{name} 的名称变更或缺少说明")
                check(move["type"] == int(skill.get("ultimate", False)),
                      f"{name} 的技能类型变更")
                check(not int(move["behavior"]) & 2, f"{name} 是被动技能，不能按主动施法指导")
            count += 1
    pairs = book["pairs"]
    matchups = {(p["hero"], p["enemy"]) for p in pairs}
    source = "本地及 Valve" if directory else "本地"
    print(f"{source}核对通过。{len(entries)} 名英雄，{count} 条技能教学，"
          f"{len(matchups)} 种有方向的对线组合，{len(pairs)} 条对线建议。")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--valve-dir", type=Path, help="已下载的 herolist 和 herodata 目录")
    parser.add_argument("--fetch", action="store_true", help="从 Valve 下载并更新指定目录里的缓存")
    args = parser.parse_args()
    if args.fetch and not args.valve_dir:
        parser.error("--fetch 需要 --valve-dir 指定独立的缓存目录")
    audit(read(DATA / "hero_guides.json"), read(DATA / "meta_current.json"),
          args.valve_dir, args.fetch)


if __name__ == "__main__":
    main()
