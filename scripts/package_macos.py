"""Build and verify a self-contained native macOS text coach."""
from pathlib import Path
import os
import plistlib
import shutil
import subprocess
import tempfile
from package_windows import (DATA, ROOT, app_version, replace_output, smoke_env,
                            verify_desktop_features, verify_setup)

target = ROOT / "target"
target.mkdir(exist_ok=True)
with tempfile.TemporaryDirectory(dir=target, prefix=".package-macos-") as tmp:
    tmp_path = Path(tmp)
    # Build only from allowlisted files in a fresh bundle.
    app = tmp_path / "D2Buddy.app"
    bundle = app / "Contents"
    resources = bundle / "Resources"
    binary = bundle / "MacOS" / "D2Buddy"
    binary.parent.mkdir(parents=True)
    (resources / "data").mkdir(parents=True)
    for name in DATA:
        shutil.copyfile(ROOT / "data" / name, resources / "data" / name)
    shutil.copy2(target / "release/d2buddy-ai", resources / "d2buddy-ai")
    subprocess.run(["clang", "-fobjc-arc", "-framework", "Cocoa", ROOT / "scripts/Overlay.m",
                    "-o", resources / "d2-overlay-mac"], check=True)
    subprocess.run(["clang", "-fobjc-arc", "-framework", "Cocoa", ROOT / "scripts/Desktop.m",
                    "-o", binary], check=True)
    (bundle / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleExecutable="D2Buddy", CFBundleName="D2Buddy", CFBundlePackageType="APPL",
        CFBundleIdentifier="com.donaldkuck.d2buddy", CFBundleVersion=app_version(),
        CFBundleShortVersionString=app_version(), NSHighResolutionCapable=True,
        NSMicrophoneUsageDescription="仅在语音教练中使用麦克风，以便在本机识别你的问题。")))
    test = tmp_path / "SetupTest.app"
    shutil.copytree(app, test)
    test_binary = test / "Contents/MacOS/D2Buddy"
    subprocess.run(["clang", "-DTEST_SETUP", "-fobjc-arc", "-framework", "Cocoa",
                    ROOT / "scripts/Desktop.m", "-o", test_binary], check=True)
    verify_setup(test_binary, tmp_path)
    for path in [resources / "d2buddy-ai", resources / "d2-overlay-mac", app]:
        subprocess.run(["codesign", "--force", "--sign", "-", path], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    sample = tmp_path / "sample.jsonl"
    sample.write_text('{"ms":0,"payload":{"player":{"team_name":"radiant"}}}\n', encoding="utf-8")
    subprocess.run([resources / "d2buddy-ai", "--gsi-replay", sample], cwd=resources, check=True)
    subprocess.run([resources / "d2-overlay-mac", "--check"], cwd=ROOT, check=True)
    result = subprocess.run([resources / "d2buddy-ai", "--print-gsi-cfg"],
                            cwd=resources, capture_output=True, check=True)
    assert b"127.0.0.1" in result.stdout
    verify_desktop_features(resources / "d2buddy-ai", resources,
                            dict(os.environ), tmp_path / "profile-test")
    archive = tmp_path / "D2Buddy-macOS.zip"
    subprocess.run(["ditto", "-c", "-k", "--keepParent", app, archive], check=True)
    replace_output(app, target / "D2Buddy.app")
    replace_output(archive, target / "D2Buddy-macOS.zip")
