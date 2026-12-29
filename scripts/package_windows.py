"""Stage the local text coach using an explicit list of distributable files."""
from pathlib import Path
import os
import re
import subprocess
import tempfile
import shutil

ROOT = Path(__file__).resolve().parents[1]
DATA = ("meta_current.json", "hero_guides.json", "pro_lanes.json",
        "pro_rotations.json", "pro_fights.json", "item_names.tsv")


def app_version():
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', text)
    return match.group(1) if match else "0.0.0"


def smoke_env(base, profile):
    env = dict(base, D2BUDDY_DESKTOP="1", D2BUDDY_DATA_DIR=str(profile))
    return env


def seed_voice_markers(profile):
    # Model download itself is not exercised by packaging; these markers let the
    # packaged binary verify that voice setup is compiled in without network access.
    for name in (
        "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/model.int8.onnx",
        "silero_vad.onnx",
        "kokoro-multi-lang-v1_1/model.onnx",
        "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    ):
        path = profile / "models" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"marker")


def verify_desktop_features(exe, cwd, base_env, profile):
    version = subprocess.run([exe, "--version"], cwd=cwd, env=base_env,
                             stdout=subprocess.PIPE, timeout=30, check=True)
    if app_version().encode() not in version.stdout:
        raise RuntimeError("Packaged app version mismatch")
    env = smoke_env(base_env, profile)
    status = subprocess.run([exe, "--desktop-status"], cwd=cwd, env=env,
                            stdout=subprocess.PIPE, timeout=30, check=True)
    if "连接状态".encode() not in status.stdout:
        raise RuntimeError("Desktop status command failed")
    subprocess.run([exe, "--dashboard"], cwd=cwd, env=env,
                   stdout=subprocess.PIPE, timeout=30, check=True)
    page = profile / "growth-dashboard.html"
    if not page.is_file() or "D2Buddy" not in page.read_text(encoding="utf-8"):
        raise RuntimeError("Offline growth dashboard was not generated")
    subprocess.run([exe, "--export-diagnostics"], cwd=cwd, env=env,
                   stdout=subprocess.PIPE, timeout=30, check=True)
    reports = list(profile.glob("d2buddy-diagnostics-*.txt"))
    if not reports or "D2Buddy AI 诊断包" not in reports[0].read_text(encoding="utf-8"):
        raise RuntimeError("Diagnostics report was not generated")
    seed_voice_markers(profile)
    # Never submit synthetic markers to the download verifier: a bad Silero
    # checksum correctly triggers a network download. Check feature support separately.
    settings = subprocess.run([exe, "--settings-get"], cwd=cwd, env=env,
                              stdout=subprocess.PIPE, timeout=30, check=True)
    if b"voice_local_compiled=1" not in settings.stdout:
        raise RuntimeError("Packaged binary lacks local speech support")
    if b"voice_models_status=ready" not in settings.stdout or b"coach_mode=macro" not in settings.stdout:
        raise RuntimeError("Packaged settings read failed")
    save = subprocess.run(
        [exe, "--settings-set", "coach_mode=detailed", "--settings-set", "stats_bracket=6",
         "--settings-set", "auto_dashboard=0", "--settings-set", "voice_trigger_mode=wake_word",
         "--settings-set", "read_aloud=1", "--settings-set", "panel_side=1",
         "--settings-set", "panel_alpha=2", "--settings-set", "panel_font=1",
         "--settings-set", "panel_hold=2", "--settings-set", "local_vision=1",
         "--settings-set", "wake_word=hey buddy"],
        cwd=cwd, env=env, stdout=subprocess.PIPE, timeout=30, check=True,
    )
    if "已保存".encode() not in save.stdout:
        raise RuntimeError("Packaged settings save failed")
    settings = subprocess.run([exe, "--settings-get"], cwd=cwd, env=env,
                              stdout=subprocess.PIPE, timeout=30, check=True)
    for expected in (b"coach_mode=detailed", b"stats_bracket=6", b"auto_dashboard=0",
                     b"voice_trigger_mode=wake_word", "wake_word=hey buddy".encode(),
                     b"read_aloud=1", b"panel_side=1", b"panel_alpha=2",
                     b"panel_font=1", b"panel_hold=2", b"local_vision=1",
                     b"voice_models_status=ready"):
        if expected not in settings.stdout:
            raise RuntimeError(f"Saved desktop setting missing: {expected!r}")
    invalid = subprocess.run([exe, "--settings-set", "stats_bracket=9"], cwd=cwd, env=env,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
    if invalid.returncode == 0:
        raise RuntimeError("Invalid desktop setting was accepted")
    remove = subprocess.run([exe, "--voice-models-remove"], cwd=cwd, env=env,
                            stdout=subprocess.PIPE, timeout=30, check=True)
    if "已删除".encode() not in remove.stdout:
        raise RuntimeError("Packaged voice model removal failed")
    settings = subprocess.run([exe, "--settings-get"], cwd=cwd, env=env,
                              stdout=subprocess.PIPE, timeout=30, check=True)
    if b"voice_models_status=missing" not in settings.stdout:
        raise RuntimeError("Voice models still reported after removal")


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
    env = dict(os.environ, STEAM_PATH=str(steam), HOME=str(tmp), USERPROFILE=str(tmp),
               D2BUDDY_DATA_DIR=str(tmp / "setup-profile"))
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
    verify_desktop_features(dest / "d2buddy-ai.exe", dest, dict(os.environ),
                            dest.parent.parent / "profile-test")


if __name__ == "__main__":
    if os.name != "nt":
        raise SystemExit("Build the Windows package on Windows")
    target = ROOT / "target"
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "游戏联动 Windows"
        dest.mkdir()
        csc = Path(os.environ["SystemRoot"]) / "Microsoft.NET/Framework/v4.0.30319/csc.exe"
        numeric = ".".join((app_version().split("-")[0].split(".") + ["0", "0", "0"])[:4])
        version_cs = Path(tmp) / "VersionInfo.cs"
        version_cs.write_text(
            "using System.Reflection;\n"
            f'[assembly: AssemblyVersion("{numeric}")]\n'
            f'[assembly: AssemblyFileVersion("{numeric}")]\n'
            f'[assembly: AssemblyInformationalVersion("{app_version()}")]\n',
            encoding="utf-8",
        )
        subprocess.run([csc, "/nologo", "/codepage:65001", "/target:winexe", "/optimize+",
                        "/r:System.Windows.Forms.dll", "/r:System.Drawing.dll",
                        f"/out:{dest / 'D2Buddy.exe'}",
                        ROOT / "scripts/windows/Desktop.cs", version_cs], check=True)
        shutil.copyfile(ROOT / "scripts/windows/使用说明.txt", dest / "使用说明.txt")
        stage(dest / "app", target / "release/d2buddy-ai.exe", target / "d2-overlay.exe")
        test = dest / "SetupTest.exe"
        subprocess.run([csc, "/nologo", "/codepage:65001", "/target:winexe", "/define:TEST_SETUP",
                        "/r:System.Windows.Forms.dll", "/r:System.Drawing.dll",
                        f"/out:{test}", ROOT / "scripts/windows/Desktop.cs", version_cs], check=True)
        verify_setup(test, Path(tmp))
        test.unlink()
        verify(dest / "app")
        (dest / "sample.jsonl").unlink()
        archive = Path(tmp) / "D2Buddy-Windows-portable.zip"
        shutil.make_archive(str(archive.with_suffix("")), "zip",
                            root_dir=dest.parent, base_dir=dest.name)
        replace_output(dest, target / "windows-portable")
        replace_output(archive, target / archive.name)
