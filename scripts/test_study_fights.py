"""离线复核交战窗口、队伍方向和验证集隔离。"""
import unittest

from scripts.study_fights import SLOTS, extract, observations, selected, split, trade_sides


def fixture(mid=1, start=100):
    p = [{"hero": i+1, "slot": slot, "kills": [], "wards": []} for i, slot in enumerate(sorted(SLOTS))]
    p[5]["kills"] = [554, 555, 584]
    p[5]["wards"] = [599, 601, 660, 661]
    return {"id": mid, "duration": 1200, "start": start, "leagueid": 5, "r": 0, "d": 3, "players": p,
            "objectives": [
                ["600", "building_kill", "npc_dota_badguys_tower1_top", None],
                ["601", "building_kill", "npc_dota_goodguys_tower1_top", None],
                ["643", "building_kill", "npc_dota_badguys_melee_rax_bot", None],
                ["660", "CHAT_MESSAGE_ROSHAN_KILL", None, "3"],
                ["661", "building_kill", "npc_dota_badguys_tower1_bot", None]]}


class StudyFights(unittest.TestCase):
    def test_boundaries_and_dire_perspective(self):
        m = extract(fixture())
        self.assertEqual(m["cases"], [{"at": 600, "score": [0, 3], "burst": [0, 2],
                                       "towers_lost": [1, 0], "roshan": [0, 1], "wards": [0, 2]}])
        m["cases"].append({**m["cases"][0], "at": 900})
        self.assertEqual(list(observations([m])), [(10, [1, 0, 1, 0, 1, 0])])

    def test_score_must_match_and_full_future_must_be_available(self):
        m = fixture()
        m["r"] = 1
        self.assertIsNone(extract(m))
        m["players"][0]["kills"] = [600]
        self.assertEqual(extract(m)["cases"][0]["at"], 616)
        m["duration"] = 675
        self.assertFalse(extract(m)["cases"])

    def test_never_uses_future_objectives_to_select_an_opportunity(self):
        m = fixture()
        original = extract(m)["cases"][0]
        m["objectives"] = [["700", "CHAT_MESSAGE_ROSHAN_KILL", None, "2"]]
        updated = extract(m)["cases"][0]
        for key in ["score", "burst", "at"]:
            self.assertEqual(original[key], updated[key])
        self.assertNotEqual(original["roshan"], updated["roshan"])

    def test_trade_windows_keep_both_sides_and_skip_single_kills(self):
        m = {"cases": [
            {"at": 700, "burst": [1, 1], "towers_lost": [0, 1], "roshan": [0, 0], "wards": [1, 0]},
            {"at": 800, "burst": [1, 1], "towers_lost": [1, 1], "roshan": [1, 0], "wards": [0, 0]},
            {"at": 900, "burst": [1, 0], "towers_lost": [0, 0], "roshan": [0, 0], "wards": [0, 0]},
            {"at": 1300, "burst": [2, 2], "towers_lost": [0, 0], "roshan": [0, 1], "wards": [0, 1]},
        ]}
        self.assertEqual([(p, k, c["at"]) for p, k, c in selected([m])],
                         [(10, "trade", 700), (20, "trade", 1300)])
        self.assertEqual(list(trade_sides([m])), [
            (10, [0, 0, 1]), (10, [1, 0, 0]), (20, [0, 0, 0]), (20, [0, 1, 1])])

    def test_whole_matches_only_and_no_duplicates(self):
        book = {"profiles": {"h": {"mid": {"matches": [1, 2, 3]}}},
                "from": 1, "until": 5000, "leagues": [{"id": 5}]}
        rows = [fixture(), fixture(2, 2000), fixture(3, 1000), fixture(4, 30)]
        train, valid = split(rows, book, 2000)
        self.assertEqual([m["id"] for m in train], [1])
        self.assertEqual([m["id"] for m in valid], [2])
        with self.assertRaises(ValueError):
            split(rows + rows[:1], book, 2000)
