"""Summarize captured GSI fields without printing player data or match IDs."""
import argparse
import json
from collections import Counter, defaultdict
from pathlib import Path


def summarize(lines):
    frames = 0
    sides = Counter()
    fields = defaultdict(set)
    buildings = defaultdict(dict)
    for frames, line in enumerate(lines, 1):
        try:
            payload = json.loads(line)["payload"]
            if not isinstance(payload, dict):
                raise TypeError
        except (ValueError, KeyError, TypeError) as exc:
            raise ValueError(f"Invalid GSI record at line {frames}") from exc
        for section in ("map", "player", "hero"):
            value = payload.get(section)
            if isinstance(value, dict):
                fields[section].update(value.keys())
        fields["payload"].update(payload.keys())
        groups = payload.get("buildings")
        if not isinstance(groups, dict):
            continue
        for side, group in groups.items():
            if not isinstance(group, dict) or not group:
                continue
            sides[side] += 1
            for name, data in group.items():
                if not isinstance(data, dict):
                    continue
                hp, maximum = data.get("health"), data.get("max_health")
                if not (type(hp) is int and type(maximum) is int and 0 <= hp <= maximum and maximum > 0):
                    continue
                item = buildings[side].setdefault(name, dict(frames=0, min_hp=hp, max_seen_hp=hp))
                item["frames"] += 1
                item["min_hp"] = min(item["min_hp"], hp)
                item["max_seen_hp"] = max(item["max_seen_hp"], hp)
    return dict(frames=frames, side_frames=sides, buildings=buildings,
                fields={k: sorted(v) for k, v in fields.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    args = parser.parse_args()
    with args.capture.open(encoding="utf-8") as stream:
        print(json.dumps(summarize(stream), indent=2, ensure_ascii=False))
