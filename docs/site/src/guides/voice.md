# Voice: transcription and spoken replies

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
  Without `ffmpeg`, whisper.cpp is not reported ready (`hespa doctor` says why): it could
  only read WAV files, not the voice notes chats send.
- Without any backend, chats get a short setup hint and the file is forwarded to the bot
  as is.
- One transcription is limited to `timeout_secs` (default 300).

## Spoken replies

Bots can also answer with their voice in Telegram, Discord and Slack. The text reply is
always sent; the audio follows after the turn.

1. **Turn it on per chat** with `/voice on` (`/voice off`, `/voice status`). The choice is
   kept in `<data_dir>/chat-voice.json`. `[voice.speak] default_on = true` speaks in every
   chat that did not opt out.
2. **Pick a speech backend.** With `backend = "auto"` Hespa uses the first one available:

   | Backend | What you need |
   |---|---|
   | OpenAI-compatible endpoint | A server answering `/v1/audio/speech` (OpenAI, Kokoro-FastAPI, LocalAI, speaches, …) in `[voice.speak.endpoint]` |
   | Piper | `piper` on `PATH` and a voice model (`piper_model`, `$HESPA_PIPER_MODEL` or `<data_dir>/models/*.onnx`) |
   | macOS `say` | Nothing (built in) |
   | eSpeak | `espeak-ng` or `espeak` on `PATH` |

   ```toml
   [voice.speak]
   backend = "auto"          # auto | endpoint | piper | say | espeak | off
   max_chars = 600           # longer replies use long_reply
   long_reply = "excerpt"    # excerpt | summary | text_only

   [voice.speak.endpoint]
   base_url = "http://127.0.0.1:8880/v1"
   model = "tts-1"
   voice = "alloy"
   ```

3. **Check it:** `hespa doctor` lists the speech backends, and
   `hespa speak "Hello from Hespa" -o hello.ogg` synthesizes locally without a daemon.

How it works:

- Markdown, code blocks, tables and URLs are stripped before speaking.
- Long replies are cut at a sentence (`excerpt`), summarized by an OpenAI-compatible model
  (`summary`, using `[voice.speak.summary]`, then `[playbooks.llm]`, then the excerpt), or
  not spoken (`text_only`).
- With `ffmpeg` on `PATH` the audio becomes OGG/Opus: Telegram gets a native voice note,
  Discord and Slack an audio attachment. Without `ffmpeg` the raw file is sent.

## See also

- [Chat channels](chat-channels.md)
- [`[voice]` and `[voice.speak]` keys](../reference/config.md)
- [Playbooks](playbooks.md)
