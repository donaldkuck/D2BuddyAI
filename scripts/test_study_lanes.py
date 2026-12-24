"""离线检查转线样本和英雄、分工、比赛编号的关联。"""
import unittest

from scripts.study_lanes import build


class StudyLanes(unittest.TestCase):
    def setUp(self):
        self.book = {"source": "OpenDota Explorer", "patch": "A", "profiles": {
            "hero": {"off_core": {"games": 10, "matches": list(range(10, 0, -1))}}}}
        self.rows = [{"id": mid, "mode": 2, "players": {"hero": {"lane": "off"}}}
                     for mid in range(1, 12)]

    def test_holds_out_unlisted_matches_and_sorts(self):
        result = build(self.book, reversed(self.rows))
        self.assertEqual(result["patch"], "A")
        self.assertEqual([r["id"] for r in result["groups"][0]["matches"]], list(range(1, 11)))

    def test_rejects_missing_duplicate_or_mismatched_matches(self):
        for reports in [self.rows[1:], self.rows + self.rows[:1]]:
            with self.assertRaises(ValueError):
                build(self.book, reports)
        for changes in [{"mode": 23}, {"players": {"hero": {"lane": "mid"}}}, {"players": {}}]:
            with self.assertRaises(ValueError):
                build(self.book, [{**self.rows[0], **changes}] + self.rows[1:])
