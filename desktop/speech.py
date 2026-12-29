import base64
import io
import json
import sys

from faster_whisper import WhisperModel

model = WhisperModel("base", device="cpu", compute_type="int8", cpu_threads=4,
                     local_files_only=True)
print("ready", flush=True)
for line in sys.stdin:
    try:
        audio = io.BytesIO(base64.b64decode(line.strip(), validate=True))
        segments, _ = model.transcribe(audio, language="id", beam_size=1, temperature=0,
                                      condition_on_previous_text=False,
                                      hotwords="Calculator, Discord, Spotify, Brave, Roblox, Notepad, Chrome, Edge, File Explorer, Steam, Task Manager, Settings, Terminal, Paint, Word, Excel, VS Code, YouTube, Lucius")
        parts = list(segments)
        text = " ".join(p.text.strip() for p in parts)
        if any(p.no_speech_prob > 0.5 or p.avg_logprob < -1 for p in parts):
            text = ""
    except Exception:
        text = ""
    print(json.dumps(text), flush=True)
