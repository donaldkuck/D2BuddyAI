"""Build and verify a self-contained native macOS text coach."""
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
from package_windows import DATA, ROOT, verify_setup

target = ROOT / "target"
with tempfile.TemporaryDirectory() as tmp:
    app = target / "D2Buddy.app"
    bundle = app / "Contents"
    resources = bundle / "Resources"
    binary = bundle / "MacOS" / "D2Buddy"
    # Build only from allowlisted files in a fresh bundle.
    if app.exists():
        raise SystemExit(f"Move the previous build out of {app} before packaging")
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
        CFBundleIdentifier="com.donaldkuck.d2buddy", CFBundleVersion="1",
        CFBundleShortVersionString="0.1", NSHighResolutionCapable=True)))
    test = Path(tmp) / "SetupTest.app"
    shutil.copytree(app, test)
    test_binary = test / "Contents/MacOS/D2Buddy"
    subprocess.run(["clang", "-DTEST_SETUP", "-fobjc-arc", "-framework", "Cocoa",
                    ROOT / "scripts/Desktop.m", "-o", test_binary], check=True)
    verify_setup(test_binary, Path(tmp))
    for path in [resources / "d2buddy-ai", resources / "d2-overlay-mac", app]:
        subprocess.run(["codesign", "--force", "--sign", "-", path], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    sample = Path(tmp) / "sample.jsonl"
    sample.write_text('{"ms":0,"payload":{"player":{"team_name":"radiant"}}}\n', encoding="utf-8")
    subprocess.run([resources / "d2buddy-ai", "--gsi-replay", sample], cwd=resources, check=True)
    subprocess.run([resources / "d2-overlay-mac", "--check"], cwd=ROOT, check=True)
    result = subprocess.run([resources / "d2buddy-ai", "--print-gsi-cfg"],
                            cwd=resources, capture_output=True, check=True)
    assert b"127.0.0.1" in result.stdout
    subprocess.run(["ditto", "-c", "-k", "--keepParent", app, target / "D2Buddy-macOS.zip"], check=True)
