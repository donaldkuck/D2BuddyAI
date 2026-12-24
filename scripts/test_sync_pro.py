"""离线校验赛事聚合和样本筛选。python3 -B -m unittest scripts.test_sync_pro"""
import unittest
from datetime import date

from scripts.sync_pro import SLOTS, build, group, window


def fixture(mid):
    players = []
    for i, slot in enumerate(sorted(SLOTS)):
        players.append({
            "slot": slot, "hero": i + 1, "lane": [2, 1, 1, 3, 3][i % 5],
            "roam": False, "lh5": 12, "lh10": [45, 42, 15, 39, 18][i % 5],
            "skills": [10, 11, 10], "buys": [[85, "bottle"], [35, "bottle"], [901, "blink"]],
        })
    return {"id": mid, "start": 150, "leagueid": 1, "name": "test",
            "radiant_win": mid % 2 == 0, "players": players}


def book(rows):
    meta = {
        "patch_version": "test", "valid_items": ["bottle", "blink"], "items": {},
        "heroes": {"test": {"abilities": [{"name": "kick", "description": "test"}]}},
    }
    return build(rows, meta, {"1": {"name": "test"}}, {"10": "kick", "11": "roll"}, 100, 200, [1])


class ProSamples(unittest.TestCase):
    def test_next_patch_and_utc_cutoff_both_bound_the_window(self):
        patches = [{"patch_number": "A", "patch_timestamp": 100},
                   {"patch_number": "B", "patch_timestamp": 200}]
        self.assertEqual(window(patches,"A",date(1970,1,2)), (100,200))
        self.assertEqual(window(patches,"B",date(1970,1,2)), (200,86400))
        with self.assertRaises(ValueError):
            window(patches,"C",date(1970,1,2))

    def test_ambiguous_duos_and_roamers_are_not_assigned(self):
        players = fixture(1)["players"]
        self.assertEqual(group(players,players[1]), "safe_core")
        self.assertEqual(group(players,players[2]), "safe_support")
        players[1]["lh10"] = 16
        self.assertIsNone(group(players,players[2]))
        players[0]["roam"] = True
        self.assertIsNone(group(players,players[0]))

    def test_deduplication_outcomes_timings_and_boundaries(self):
        games = [fixture(n) for n in range(10)]
        wrong_time, wrong_league, incomplete = fixture(11), fixture(12), fixture(13)
        wrong_time["start"] = 200
        wrong_league["leagueid"] = 2
        incomplete["players"][3]["skills"] = None
        result = book(games + [games[1], wrong_time, wrong_league, incomplete])
        self.assertEqual(result["games"],10)
        profile = result["profiles"]["test"]["mid"]
        self.assertEqual(profile["wins"],5)
        self.assertEqual(profile["first"], {"name":"kick", "games":10})
        self.assertEqual(profile["twice_by_third"],profile["first"])
        self.assertEqual(profile["items"],[{"name":"bottle","games":10,"median_sec":35}])

    def test_small_or_split_samples_do_not_produce_skill_claims(self):
        games = [fixture(n) for n in range(10)]
        with self.assertRaises(ValueError):
            book(games[:9])
        for match in games[:5]:
            match["players"][0]["skills"] = [11, 10, 11]
        profile = book(games)["profiles"]["test"]["mid"]
        self.assertIsNone(profile["first"])
        self.assertIsNone(profile["twice_by_third"])
