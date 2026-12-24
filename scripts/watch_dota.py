"""macOS double-click launcher. Keep the lock across exec, never stop other listeners."""
import fcntl
import os
from pathlib import Path
import signal
import subprocess
import sys

root = Path(__file__).resolve().parents[1]
os.chdir(root)
target = root / "target"
target.mkdir(exist_ok=True)
binary = target / "debug" / "d2buddy-ai"
stop = sys.argv[1:] == ["stop"]
with (target / "watch-dota.pid").open("a+") as lock:
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        if not stop:
            print("游戏联动已在运行，请查看原来的终端窗口。")
            sys.exit(0)
        lock.seek(0)
        pid = int(lock.read())
        cmd = subprocess.run(["/bin/ps", "-p", str(pid), "-o", "command="],
                             capture_output=True, text=True).stdout.strip()
        if cmd != f"{binary} --watch-dota":
            sys.exit("无法确认联动进程，请在原窗口按 Ctrl+C。")
        os.kill(pid, signal.SIGTERM)
        print("已发送停止联动请求。")
        sys.exit(0)
    if stop:
        print("当前没有通过此入口启动的联动。")
        sys.exit(0)
    if not binary.exists():
        subprocess.run(["cargo", "build", "--locked", "-p", "d2buddy-app"], check=True)
    source = root / "scripts" / "Overlay.m"
    overlay = target / "d2-overlay-mac"
    if sys.platform == "darwin" and os.environ.get("D2BUDDY_NO_OVERLAY") != "1":
        try:
            if not overlay.exists() or overlay.stat().st_mtime < source.stat().st_mtime:
                print("正在编译本机悬浮面板…", flush=True)
                subprocess.run(["/usr/bin/clang", "-fobjc-arc", "-framework", "Cocoa", str(source), "-o", str(overlay)], check=True)
            os.environ["D2BUDDY_OVERLAY"] = str(overlay)
        except (OSError, subprocess.CalledProcessError) as exc:
            print(f"面板不可用，继续使用终端。{exc}", flush=True)
    lock.truncate(0)
    lock.write(str(os.getpid()))
    lock.flush()
    os.set_inheritable(lock.fileno(), True)
    os.execl(binary, str(binary), "--watch-dota")
