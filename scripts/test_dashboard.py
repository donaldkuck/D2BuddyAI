import tempfile
import unittest
from pathlib import Path

import dashboard


class DashboardTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "practice.toml"
        self.output = self.path.with_suffix(".html")

    def test_empty_and_legacy(self):
        self.assertEqual(dashboard.build(self.path, self.output), 0)
        self.assertFalse(self.path.exists())
        self.path.write_text('version=2\n[[games]]\npatch="7"\nhero="npc_dota_hero_earth_spirit"\nlane="mid"\ndrill="NoFlag"\n')
        row, = dashboard.load_games(self.path)
        self.assertIsNone(row["deaths"])
        self.assertEqual(row["hero"], "大地之灵")

    def test_stats_and_safe_output(self):
        self.path.write_text('''version=3
[[games]]
patch="</script>"
hero="npc_dota_hero_earth_spirit"
lane="mid"
drill="LastHit5"
[games.stats]
five=17
ten=42
deaths=0
bkb_ready_at_death=true
wand_ready_at_death=false
[games.stats.items]
bottle=85
''')
        row, = dashboard.load_games(self.path)
        self.assertIs(row["bkb_ready_at_death"], True)
        self.assertNotIn("wand_ready_at_death", row)
        self.assertEqual((row["deaths"], row["items"]["魔瓶"]), (0,85))
        self.assertEqual(dashboard.build(self.path, self.output),1)
        page = self.output.read_text()
        self.assertEqual(page.count("</script>"),1)
        self.path.write_text(self.path.read_text().replace("bottle=85","bottle=-1"))
        with self.assertRaises(ValueError):
            dashboard.build(self.path, self.output)
        self.assertEqual(self.output.read_text(),page)


if __name__ == "__main__":
    unittest.main()
