#!/usr/bin/env python3
"""用合成问题回放连续聆听。只用本机模拟服务、临时文件和静音输出。"""
import http.server
import json
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
import wave

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "target" / "release" / ("d2buddy-ai.exe" if sys.platform == "win32" else "d2buddy-ai")
QUESTIONS = [
    ("我现在应该出什么装备？", 7),
    ("为什么？", 7),
    ("那第二件呢？", 7),
    ("刚才说的那个多少钱？", 8),
    ("我还差多少金币？", 12),
    ("忘掉刚才的对话。", 10),
    ("再说一遍。", 6),
]


class FakeCoach(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        if self.path != "/chat/completions" or self.headers.get("Authorization"):
            self.send_error(400)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        self.server.calls.append(messages)
        question = messages[-1]["content"].splitlines()[0]
        responses = {"装备": "先出黑皇杖。", "为什么": "防连续控制。", "第二件": "接着考虑跳刀。"}
        line = next((v for word, v in responses.items() if word in question), "请再说一次。")
        chunk = json.dumps({"choices": [{"delta": {"content": line}}]}, ensure_ascii=False)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(f"data: {chunk}\n\ndata: [DONE]\n\n".encode())


def make_recording(directory, command):
    audio = directory / "input.wav"
    with wave.open(str(audio), "wb") as output:
        for i, (text, seconds) in enumerate(QUESTIONS):
            path = directory / f"q{i}.wav"
            subprocess.run([*command, "--voice-tts", text, "--output-wav", path],
                           cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           check=True, timeout=90)
            with wave.open(str(path), "rb") as source:
                if i == 0:
                    output.setparams(source.getparams())
                    silence = bytes(source.getframerate() * source.getnchannels() * source.getsampwidth())
                    output.writeframes(silence)
                output.writeframes(source.readframes(source.getnframes()))
                output.writeframes(silence * seconds)
    return audio


def inject_game(process, url, calls):
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for i in range(400):
        if process.poll() is not None:
            raise RuntimeError("监听程序提前退出")
        try:
            with client.open(url + "health", timeout=0.5) as response:
                if response.read() == b"ok":
                    break
        except OSError:
            pass
        time.sleep(0.05)
    else:
        raise RuntimeError("未能连接本地 GSI")

    def push(clock, gold):
        data = {
            "map": {"clock_time": clock, "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"},
            "player": {"kills": 0, "deaths": 0, "assists": 0, "gold": gold},
            "hero": {"name": "npc_dota_hero_obsidian_destroyer", "alive": True,
                     "level": 4, "health_percent": 91},
        }
        request = urllib.request.Request(url, data=json.dumps(data).encode(),
                                         headers={"Content-Type": "application/json"})
        client.open(request, timeout=3).close()

    push(103, 5000)
    for _ in range(200):
        if calls:
            push(110, 1700)
            return
        time.sleep(0.1)
    raise RuntimeError("第一句没有到达模拟模型")


def replay(directory, server):
    config = directory / "config.toml"
    config.write_text(f'[llm]\nprovider="http"\nmodel="fake"\napi_key_env=""\n'
                      f'base_url="http://127.0.0.1:{server.server_port}"\n'
                      '[voice]\ntrigger_mode="open_mic_vad"\n[vision]\nenabled=false\n',
                      encoding="utf-8")
    command = [APP, "--config", config]
    audio = make_recording(directory, command)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    log = directory / "output.log"
    with log.open("wb") as f:
        process = subprocess.Popen([*command, "--port", str(port), "--voice-listen", "--with-gsi",
                                    "--playback-sink", "null", "--voice-input", audio],
                                   cwd=ROOT, stdout=f, stderr=subprocess.STDOUT)
        try:
            inject_game(process, f"http://127.0.0.1:{port}/", server.calls)
            if process.wait(timeout=145):
                raise RuntimeError("监听程序退出异常")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            text = log.read_text(encoding="utf-8", errors="replace")
            for line in text.splitlines():
                if any(key in line for key in ("你:", "教练:", "Error:", "[barge-in]")):
                    print(line)
    calls = server.calls
    if [len(messages) for messages in calls] != [2, 4, 6]:
        raise RuntimeError("期望三次模型请求，各含 2、4、6 条消息")
    if "先出黑皇杖" not in calls[1][2]["content"] or "当前金币 1700" not in calls[1][-1]["content"]:
        raise RuntimeError("追问缺少原回答或最新金币")
    if "[vision]" in text or text.count("sink=Null 首音延迟") != len(QUESTIONS):
        raise RuntimeError("未完成七次纯语音回放")
    for expected in ("2250金", "还差550金", "已清空最近对话", "还没有能复述的回答"):
        if expected not in text:
            raise RuntimeError(f"缺少预期答复 {expected}")
    print("连续七轮回放通过，共三次本地模拟模型请求。")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="d2-dialogue-") as tmp, \
            http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeCoach) as server:
        server.calls = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            replay(Path(tmp), server)
        finally:
            server.shutdown()
