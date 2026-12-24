"""Stage the local text coach using an explicit list of distributable files."""
from pathlib import Path
import os
import subprocess
import tempfile
import shutil

ROOT = Path(__file__).resolve().parents[1]
DATA = ("meta_current.json", "hero_guides.json", "pro_lanes.json",
        "pro_rotations.json", "pro_fights.json", "item_names.tsv")


def stage(dest, app, overlay):
    dest.mkdir()
    (dest / "data").mkdir()
    for name in DATA:
        shutil.copyfile(ROOT / "data" / name, dest / "data" / name)
    shutil.copy2(app, dest / "d2buddy-ai.exe")
    shutil.copy2(overlay, dest / "d2-overlay.exe")
    for source, name in (("start.cmd", "启动游戏联动.cmd"), ("check.cmd", "检查游戏连接.cmd"),
                         ("使用说明.txt", "使用说明.txt")):
        text = (ROOT / "scripts/windows" / source).read_text(encoding="utf-8")
        (dest / name).write_bytes(text.replace("\n", "\r\n").encode("utf-8"))


def verify(dest):
    # Keep the sample outside the shipped directory. No game, API or listener required.
    sample = dest.parent / "sample.jsonl"
    sample.write_text('{"ms":0,"payload":{"player":{"team_name":"radiant"}}}\n', encoding="utf-8")
    result = subprocess.run([dest / "d2buddy-ai.exe", "--gsi-replay", sample],
                            cwd=dest, stdout=subprocess.PIPE, timeout=30, check=True)
    if b"[meta] loaded patch" not in result.stdout or b"[gsi] 1 " not in result.stdout:
        raise RuntimeError("Packaged coach did not load the data and replay one frame")
    with subprocess.Popen([dest / "d2-overlay.exe"], cwd=dest, stdin=subprocess.PIPE) as panel:
        try:
            panel.communicate(b"toggle\n" + (ROOT / "scripts/overlay-test.json").read_bytes(), timeout=15)
        except subprocess.TimeoutExpired:
            panel.kill()
            raise
        if panel.returncode:
            raise RuntimeError("Panel failed the pipe lifecycle test")


if __name__ == "__main__":
    if os.name != "nt":
        raise SystemExit("Build the Windows package on Windows")
    target = ROOT / "target"
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "游戏联动 Windows"
        stage(dest, target / "release/d2buddy-ai.exe", target / "d2-overlay.exe")
        verify(dest)
        shutil.copytree(dest, target / "windows-portable")
