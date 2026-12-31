# Lucius voice widget (Windows)

Needs Windows 10 or 11, [OpenCode](https://opencode.ai), [uv](https://docs.astral.sh/uv/) and a GPU with Vulkan and about 2.4 GB of free video memory. Check that `opencode models` lists `opencode/deepseek-v4.1-flash-free`.

1. Extract the zip to a folder you can write to.
2. Open PowerShell in that folder and set up speech once. The last command downloads the model (about 2 GB):

```powershell
uv venv target/speech --python 3.12
uv pip install --python target/speech -r desktop/requirements.txt
target/speech/Scripts/python.exe -c "from huggingface_hub import hf_hub_download as d; d('handy-computer/Qwen3-ASR-1.7B-gguf', 'Qwen3-ASR-1.7B-Q8_0.gguf')"
```

3. Start `lucius-widget.exe`. One click on the microphone turns listening on.

The files are not code-signed, so Windows SmartScreen may warn about them. See the [README](https://github.com/luciaans/Luciusdive#quick-start) for the commands.
