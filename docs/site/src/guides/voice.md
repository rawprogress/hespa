# Voice transcription

One shared module turns speech into text everywhere Hespa accepts audio:

- voice notes and audio files in Telegram, Discord, Slack, Matrix and Signal,
- audio attached in the TUI (`/attach`), the Web PWA and the CLI composers,
- audio and video sources of [Playbooks](playbooks.md),
- `hespa transcribe <file>` on the command line.

Transcription runs on your machine (whisper.cpp) or against any OpenAI-compatible
endpoint you configure. Nothing is sent anywhere unless you set up an endpoint.

## Prerequisites

One of these backends:

| Backend | What you need |
|---|---|
| Local whisper.cpp | `whisper-cli` (or `whisper-cpp`) and `ffmpeg` on `PATH`, plus a ggml model, e.g. `ggml-base.bin` from the [whisper.cpp models](https://huggingface.co/ggerganov/whisper.cpp) |
| OpenAI-compatible HTTP endpoint | A server answering `/v1/audio/transcriptions`: OpenAI, Groq, LocalAI, speaches, whisper.cpp `whisper-server`, … |
| Custom command | Any program that prints the transcript of an audio file to stdout |
| Python `whisper` | The `whisper` CLI on `PATH` |

## Steps

1. **Local (no configuration):** put a model into `<data_dir>/models/` (any `ggml-*.bin`), or
   point `HESPA_WHISPER_MODEL` at it. With `whisper-cli` and `ffmpeg` on `PATH`, that is all.
2. **Or configure `[voice]`** in `config.toml`:

   ```toml
   [voice]
   backend = "auto"                  # auto | local | http | off
   model = "/path/to/ggml-base.bin"  # whisper.cpp model
   language = "auto"                 # or "en", "de", …
   echo_transcript = true            # reply "Heard: …" in chats before answering

   [voice.endpoint]                  # optional OpenAI-compatible server
   base_url = "http://127.0.0.1:8000/v1"
   model = "whisper-1"
   api_key_env = "OPENAI_API_KEY"    # or "secret:<ref>"
   ```

   A custom transcriber is `command = "my-stt {input}"` (argv, no shell; `{input}` is the
   audio path). It replaces the deprecated `[telegram] whisper_cmd`.
3. **Check it:**

   ```bash
   hespa doctor                       # shows which backend is ready
   hespa transcribe ./voice-note.ogg  # no daemon needed
   hespa --json transcribe ./meeting.m4a
   ```

## How it works

- With `backend = "auto"`, a custom `command` is tried first, then local whisper.cpp, then
  the HTTP endpoint, then Python `whisper`. If one fails, the next one is tried.
- `ffmpeg` converts every input (including Telegram's Opus/OGG) to 16 kHz mono WAV for
  whisper.cpp, which then detects the language (`-l auto`) unless `language` is set.
- Without any backend, chats get a short setup hint and the file is forwarded to the bot
  as is.
- One transcription is limited to `timeout_secs` (default 300).

## See also

- [Chat channels](chat-channels.md)
- [`[voice]` keys](../reference/config.md)
- [Playbooks](playbooks.md)
