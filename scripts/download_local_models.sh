#!/usr/bin/env bash
# 下载本地离线语音 POC 所需模型到 models/（已被 .gitignore 排除，不进仓库）：
#   - SenseVoice int8（中英 ASR 非流式）        ~163MB tar
#   - Silero VAD                                ~0.6MB
#   - Kokoro int8 multi-lang v1.1（中英 TTS）   ~147MB tar
# 来源: sherpa-onnx GitHub releases（k2-fsa/sherpa-onnx）
set -euo pipefail

cd "$(dirname "$0")/.."
mkdir -p models/_downloads
cd models/_downloads

fetch_extract() {
  url="$1"
  tarball="${2:-}"
  if [ -z "$tarball" ]; then
    # 单文件资产（如 silero_vad.onnx）直接下载到 models/
    out="../$(basename "$url")"
    echo "==> $url -> $out"
    curl -L --fail -C - -o "$out" "$url"
    return
  fi
  echo "==> $url"
  curl -L --fail -C - -O "$url"
  echo "==> 解压 $tarball"
  tar -xjf "$tarball" -C ..
}

fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2" "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2"
fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx"
# Kokoro 用 float32 包：实测 int8 在 Apple Silicon 上 RTF≈0.94~1.7（反量化/算子回退），
# float 版 RTF≈0.27 且 CER 同档；int8 包仅在 float 不可用时作回退（代码自动识别目录）。
fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_1.tar.bz2" "kokoro-multi-lang-v1_1.tar.bz2"
# MeloTTS 中英（默认 TTS 后端，内置中文前端；包内 int8 是 LFS 指针未使用，代码用 float model.onnx）
fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-melo-tts-zh_en.tar.bz2" "vits-melo-tts-zh_en.tar.bz2"
# Piper 中文（流式播放自动后端；运行时还需系统 espeak-ng 做音素化：macOS `brew install espeak-ng`）
fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-zh_CN-huayan-medium.tar.bz2" "vits-piper-zh_CN-huayan-medium.tar.bz2"

# KWS 唤醒词模型（zipformer 3.3M，拼音建模）
fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01.tar.bz2" "sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01.tar.bz2"
# 英文 KWS 模型（Gigaspeech，BPE 词表）：英文唤醒词如 "hey buddy" 自动走这个包
fetch_extract "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2" "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2"

# sherpa-onnx Rust 绑定的预编译静态库归档（构建脚本自下载在需要代理时可能失败，
# 预先用 curl 拉好后通过 SHERPA_ONNX_ARCHIVE_DIR 喂给它）。
# 版本必须与 Cargo.lock 中 sherpa-onnx-sys 的版本一致（当前锁定 2.0.4）。
mkdir -p ../_archive
echo "==> sherpa-onnx v2.0.4 osx-arm64 static lib archive"
curl -L --fail -C - -o ../_archive/sherpa-onnx-v2.0.4-osx-arm64-static-lib.tar.bz2 \
  "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-osx-arm64-static-lib.tar.bz2"
echo "构建时请带上: export SHERPA_ONNX_ARCHIVE_DIR=\"\$PWD/models/_archive\""

echo "下载完成。models/ 目录内容:"
find .. -maxdepth 2 -type f | sort
