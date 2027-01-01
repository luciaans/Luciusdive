import base64
import io
import json
import os
import re
import sys

import av
import numpy as np
import transcribe_cpp
from huggingface_hub import hf_hub_download

# Qwen3-ASR handles Indonesian with English app names. It runs on the GPU through Vulkan.
# The first one that is downloaded is used. On 120 Indonesian FLEURS clips by human speakers the word
# error rate was 5.2% for 1.7B and 9.1% for 0.6B.
MODELS_BY_CHOICE = [("handy-computer/Qwen3-ASR-1.7B-gguf", "Qwen3-ASR-1.7B-Q8_0.gguf"),
                    ("handy-computer/Qwen3-ASR-0.6B-gguf", "Qwen3-ASR-0.6B-Q8_0.gguf")]
WORDS = ["Lucius", "buka", "tutup", "open", "close", "stop", "cari", "kirim", "Calculator", "kalkulator", "Discord", "Spotify", "Brave", "Roblox",
         "Notepad", "Chrome", "Edge", "File Explorer", "Steam", "Task Manager", "Settings", "Terminal",
         "Paint", "Word", "Excel", "VS Code", "YouTube", "Claude", "Codex", "Gemini",
         "Haiku", "Sonnet", "Opus", "TikTok", "Instagram", "scroll"]

# Names and verbs as the model writes them when an Indonesian accent bends the English word.
# Only listed spellings are repaired, and none of them is a real word or another app's name.
APPS = {"Calculator": "calkulator kalkuletor", "Kalkulator": "kalkulatur", "Discord": "diskord discort diskort",
        "Spotify": "spotifai spotifi spotipi", "Brave": "", "Roblox": "robloks", "Notepad": "notpad notped",
        "Chrome": "crome kroom", "Edge": "", "Explorer": "eksplorer", "Steam": "", "Settings": "setings",
        "Terminal": "", "Paint": "", "Word": "", "Excel": "eksel exel", "YouTube": "yutub yutube"}
APPS = {heard: app for app, forms in APPS.items() for heard in [app.lower(), *forms.split()]}
VERBS = {"close": "close kalos klos klose klous clos closs kelos kelose klus",
         "open": "open opan openg", "buka": "buka boka bukai bukak", "tutup": "tutup tutub totop tutuk"}
VERBS = {heard: verb for verb, forms in VERBS.items() for heard in forms.split()}

# Claude models, repaired only at the end of "pakai ..." or "model ...".
MODELS = {"haiku": "haiku haiko hayku haikyu", "sonnet": "sonnet sonet sonnett", "opus": "opus oppus opuss"}
MODELS = {heard: model for model, forms in MODELS.items() for heard in forms.split()}


# "Herdr" has no English spelling, so the model writes "herder", sometimes glued to "ke". "Herder" is also
# a dog in Indonesian, so it changes only after a word that leads to an app.
HERDR = re.compile(r"\b(ke|di|buka|tutup|open|close)\s*(?:herder|herdar|hurder|herdir|herdr)\b", re.I)


# "tik tak" is also a clock, so it changes only after a word that leads to an app.
TIKTOK = re.compile(r"\b(scroll|ke|di|buka|tutup|open|close)\s+(?:tik ?tak|tiktak|tik tok)\b", re.I)


# Words the model spells its own way. These spellings mean nothing else.
NAMES = {"funkot": re.compile(r"\b(?:fangcot|fangkot|fankot|funcot|fungkot)\b", re.I)}


def correct(text):
    """Repair a misheard verb and app name, only when the pair reads as an app command."""
    text = HERDR.sub(r"\1 Herdr", text)
    text = TIKTOK.sub(r"\1 TikTok", text)
    for name, heard in NAMES.items():
        text = heard.sub(name, text)
    model = re.match(r"^(.*\b(?:pakai|pake|ganti ke|use|switch to|model))( (?:claude|cloud|klod|klaud))? ([a-z]+)([.!?]*)$", text, re.I)
    if model and model[3].lower() in MODELS:
        return f"{model[1]}{' Claude' if model[2] else ''} {MODELS[model[3].lower()]}{model[4]}"
    match = re.match(r"^((?:(?:coba|tolong|lucius)[,.]? )*)([a-z]+)[,.]? ([a-z]+)([.!?]*)$", text, re.I)
    if not match:
        return text
    lead, verb, app, end = match.groups()
    verb, app = VERBS.get(verb.lower()), APPS.get(app.lower())
    return f"{lead}{verb} {app}{end}" if verb and app else text


# Where a name from the user's word list can stand. Anywhere else the same words may mean what they say.
LEAD = r"\b(?:(?:buka|bukain|bukakan|tutup|tutupin|ke|di|sama|pakai|pake|cari|cariin|chat|open|close|use|switch to)(?: (?:aplikasi|app|chat))?|(?:gif|stiker|sticker|emoji)(?: yang)?)"


def parse_words(text):
    """The user's word list, "Name = misheard, misheard" per line: the names and the repairs."""
    names, owners = [], {}
    for line in text.splitlines():
        name, _, forms = line.partition("=")
        name = " ".join(name.split())
        if not name or name.startswith("#"):
            continue
        names.append(name)
        for form in forms.split(","):
            if form.split():
                owners.setdefault(" ".join(form.lower().split()), set()).add(name)
    known = {name.lower() for name in names}
    repairs = []
    # A form that is itself a name, or that two names claim, could pick the wrong person.
    for form in sorted(owners, key=len, reverse=True):
        if len(owners[form]) > 1 or form in known:
            continue
        # One word can be an ordinary word, so it must be all that the lead word points to.
        end = r"\b" if " " in form else r"(?=[.,!?]*$| di\b| yang\b)"
        spoken = r"\s+".join(map(re.escape, form.split()))
        repairs.append((re.compile(rf"({LEAD}\s+){spoken}{end}", re.I), owners[form].pop()))
    return names, repairs


def repair(text, repairs):
    for heard, name in repairs:
        text = heard.sub(lambda found: found[1] + name, text)
    return text


def speech_language(setting):
    """Indonesian unless the user names another code. "auto" lets the model detect it."""
    setting = (setting or "").strip().lower() or "id"
    return None if setting == "auto" else setting


def without_echo(text, vocabulary):
    """After a name from the vocabulary the model can go on and recite the rest of it."""
    said = text.rstrip(".,!? ")
    for at in range(len(vocabulary) - 1):
        rest = " " + " ".join(vocabulary[at + 1:])
        if said.lower().endswith((vocabulary[at] + rest).lower()):
            return said[:-len(rest)]
    return text


if "--check" in sys.argv:
    assert correct("Kalos diskord.") == "close Discord."
    assert correct("Lucius, boka notpad") == "Lucius, buka Notepad"
    assert correct("Pakai haiko.") == "Pakai haiku."
    assert correct("ganti ke model cloud sonet") == "ganti ke model Claude sonnet"
    assert correct("keherder saya orang") == "ke Herdr saya orang"
    assert correct("putar lagu fangcot") == "putar lagu funkot"
    assert correct("Coba buka herder.") == "Coba buka Herdr."
    assert correct("scroll tik tak.") == "scroll TikTok."
    assert correct("bunyi tik tak jam") == "bunyi tik tak jam"
    for same in ["anjing herder saya", "pakai cloud storage", "pakai opas", "baca haiko", "tutup teams", "close world", "kalo discord", "kalo nanti", "closed discord", "buka brief",
                 "buka worldd", "Kirim hitam ke kopi susu."]:
        assert correct(same) == same, same
    names, repairs = parse_words("""# comment
        Claude Code = cloud coden, cloud code
        raka = ra ka, rakah
        kopi susu = kopi susuh, budi
        Budi = kopi susu, budy
        Bude = budy
        melet = meler, melat
    """)
    assert names == ["Claude Code", "raka", "kopi susu", "Budi", "Bude", "melet"]
    for heard, meant in [("Buka cloud coden.", "Buka Claude Code."), ("ke ra  Ka dong", "ke raka dong"),
                         ("kirim halo ke kopi susuh di discord", "kirim halo ke kopi susu di discord"),
                         ("cari rakah di discord", "cari raka di discord"),
                         ("kirim gif yang meler yang ada di favorit", "kirim gif yang melet yang ada di favorit"),
                         ("pakai stiker melat", "pakai stiker melet")]:
        assert repair(heard, repairs) == meant, heard
    for same in ["apa itu cloud code", "tes suara", "buka cloud storage", "ke rakah itu gimana", "chat budi",
                 "chat kopi susu", "kirim halo ke budy di discord", "ketik cloud coden", "hidung saya meler"]:
        assert repair(same, repairs) == same, same
    assert without_echo("Buka Claude Code raka Budi.", ["Edge", "Claude Code", "raka", "Budi"]) == "Buka Claude Code"
    assert without_echo("Buka raka.", ["Claude Code", "raka"]) == "Buka raka."
    assert speech_language(None) == "id"
    assert speech_language(" Auto ") is None
    assert speech_language("ja") == "ja"
    sys.exit(print("speech check OK"))


def decode(data):
    resampler = av.AudioResampler(format="flt", layout="mono", rate=16000)
    with av.open(io.BytesIO(data)) as container:
        frames = [out for frame in container.decode(audio=0) for out in resampler.resample(frame)]
    return np.concatenate([frame.to_ndarray()[0] for frame in frames + resampler.resample(None)])


def downloaded():
    for repo, file in MODELS_BY_CHOICE:
        try:
            return hf_hub_download(repo, file, local_files_only=True)
        except FileNotFoundError as error:
            missing = error
    raise missing


def user_words(path, cache={}):
    """Reads the list again only after the user saved it."""
    try:
        changed = os.stat(path).st_mtime_ns
        if cache.get("changed") != changed:
            with open(path, encoding="utf-8-sig") as file:
                cache["words"] = parse_words(file.read())
            cache["changed"] = changed
        return cache["words"]
    except (OSError, UnicodeError):
        return [], []


LANGUAGE = speech_language(os.environ.get("LUCIUS_SPEECH_LANGUAGE"))
model = transcribe_cpp.Model(downloaded())
session = model.session()
session.run(np.zeros(16000, dtype=np.float32), language=LANGUAGE)  # the first run compiles GPU shaders
print("ready", flush=True)
for line in sys.stdin:
    try:
        # A base64 clip, then maybe a tab and a JSON list of names that are on the screen.
        clip, _, seen = line.strip().partition("\t")
        audio = decode(base64.b64decode(clip, validate=True))
        names, repairs = user_words(sys.argv[1]) if len(sys.argv) > 1 else ([], [])
        # The last terms count most, so the user's own come last. A shorter name in front of a longer one,
        # such as "Claude" for "Claude Code", wins over it.
        vocabulary = [word for word in dict.fromkeys(WORDS + (json.loads(seen) if seen else [])) if word not in names
                      and not any(name.startswith(word + " ") for name in names)] + names
        # The model invents words for silence, so very quiet clips are dropped.
        text = ""
        if audio.size and np.abs(audio).max() > 0.02:
            text = session.run(audio, language=LANGUAGE, vocabulary=vocabulary).text.strip()
            text = correct(repair(without_echo(text, vocabulary), repairs))
        # On unclear audio the model can echo the vocabulary back. No real command names this many.
        if sum(word in text for word in vocabulary) > 6:
            text = ""
    except Exception as error:
        print(f"speech: {error!r}", file=sys.stderr, flush=True)
        text = None
    print(json.dumps(text), flush=True)
