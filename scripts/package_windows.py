"""Stage the local text coach using an explicit list of distributable files."""
from pathlib import Path
import os
import subprocess
import tempfile
import shutil

ROOT = Path(__file__).resolve().parents[1]
DATA = ("meta_current.json", "hero_guides.json", "pro_lanes.json",
        "pro_rotations.json", "pro_fights.json", "item_names.tsv")


def replace_output(source, destination):
    """Publish a verified build, replacing any previous output cleanly."""
    backup = destination.with_name(f"{destination.name}.old")
    if backup.is_dir():
        shutil.rmtree(backup)
    elif backup.exists():
        backup.unlink()
    if destination.exists():
        destination.rename(backup)
    try:
        shutil.move(str(source), str(destination))
    except BaseException:
        if destination.is_dir():
            shutil.rmtree(destination)
        elif destination.exists():
            destination.unlink()
        if backup.exists():
            backup.rename(destination)
        raise
    if backup.is_dir():
        shutil.rmtree(backup)
    elif backup.exists():
        backup.unlink()


def stage(dest, app, overlay):
    dest.mkdir()
    (dest / "data").mkdir()
    for name in DATA:
        shutil.copyfile(ROOT / "data" / name, dest / "data" / name)
    shutil.copy2(app, dest / "d2buddy-ai.exe")
    shutil.copy2(overlay, dest / "d2-overlay.exe")


def verify_setup(exe, tmp):
    steam = tmp / "Steam"
    cfg = steam / "steamapps/common/dota 2 beta/game/dota/cfg"
    cfg.mkdir(parents=True)
    account = steam / "userdata/123/config/localconfig.vdf"
    account.parent.mkdir(parents=True)
    keys = ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps", "570"]
    account.write_text("".join(f'"{k}"\n{{\n' for k in keys)
                       + '"LaunchOptions" "-gamestateintegration"\n' + "}\n"*len(keys), encoding="utf-8")
    env = dict(os.environ, STEAM_PATH=str(steam), HOME=str(tmp), USERPROFILE=str(tmp))
    for key in ("ProgramFiles", "ProgramFiles(x86)"):
        env.pop(key, None)
    subprocess.run([exe], cwd=tmp, env=env, timeout=30, check=True)
    settings = cfg / "gamestate_integration/gamestate_integration_d2buddy.cfg"
    if "127.0.0.1" not in settings.read_text(encoding="utf-8"):
        raise RuntimeError("Desktop setup failed")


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
        dest.mkdir()
        csc = Path(os.environ["SystemRoot"]) / "Microsoft.NET/Framework/v4.0.30319/csc.exe"
        subprocess.run([csc, "/nologo", "/codepage:65001", "/target:winexe", "/optimize+",
                        "/r:System.Windows.Forms.dll", "/r:System.Drawing.dll",
                        f"/out:{dest / 'D2Buddy.exe'}", ROOT / "scripts/windows/Desktop.cs"], check=True)
        shutil.copyfile(ROOT / "scripts/windows/使用说明.txt", dest / "使用说明.txt")
        stage(dest / "app", target / "release/d2buddy-ai.exe", target / "d2-overlay.exe")
        test = dest / "SetupTest.exe"
        subprocess.run([csc, "/nologo", "/codepage:65001", "/target:winexe", "/define:TEST_SETUP",
                        "/r:System.Windows.Forms.dll", "/r:System.Drawing.dll",
                        f"/out:{test}", ROOT / "scripts/windows/Desktop.cs"], check=True)
        verify_setup(test, Path(tmp))
        test.unlink()
        verify(dest / "app")
        (dest / "sample.jsonl").unlink()
        archive = Path(tmp) / "D2Buddy-Windows-portable.zip"
        shutil.make_archive(str(archive.with_suffix("")), "zip",
                            root_dir=dest.parent, base_dir=dest.name)
        replace_output(dest, target / "windows-portable")
        replace_output(archive, target / archive.name)
