#!/usr/bin/env python3
"""d2buddy-meta 知识库构建/校验脚本（Phase 1 骨架）。

当前行为（--check，默认）：离线校验 data/meta_current.json 的
内部一致性 —— 出装条目中的装备必须在 valid_items 白名单中，
另外打印补丁版本、英雄数、装备数概况。不访问网络。

正式同步流水线（Sprint 0 待定版，见 README「未决事项」）将在这里实现：
拉取官方最新补丁统计 -> LLM 提炼 recent_change -> 生成
meta_current.json + manifest.json（版本号 + 哈希，供客户端静默热更新）。
数据源与分发地址选型未定前，不写伪造的拉取逻辑。
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
META_PATH = ROOT / "data" / "meta_current.json"


def check(meta: dict) -> list[str]:
    errors: list[str] = []
    valid = set(meta.get("valid_items", []))
    if not valid:
        errors.append("valid_items 为空")
    for hero, entry in meta.get("heroes", {}).items():
        prog = entry.get("item_progression", {})
        for bucket in ("early", "core", "situational"):
            for item in prog.get(bucket, []):
                if item not in valid:
                    errors.append(f"{hero}: {bucket} 装备 {item} 不在 valid_items 白名单")
    return errors


def main() -> int:
    meta = json.loads(META_PATH.read_text(encoding="utf-8"))
    errors = check(meta)
    print(
        f"patch={meta.get('patch_version')} heroes={len(meta.get('heroes', {}))} "
        f"valid_items={len(meta.get('valid_items', []))} updated_at={meta.get('updated_at')}"
    )
    if errors:
        print("校验失败:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1
    print("校验通过：所有出装条目均在白名单内")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
