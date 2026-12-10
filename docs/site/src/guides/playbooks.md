# Playbooks

> **Experimental.** Playbooks work today, but their commands, on-disk layout and MCP tools may still change between releases.

A playbook is a curated knowledge base for one domain (a language, a framework, a product, your team's conventions). You feed it sources such as articles, videos, podcasts, PDFs, books, codebases or past sessions; Hespa splits them into chapters, indexes them for full-text search and writes a handbook. Bots search and cite playbooks while they work.

## Prerequisites

- A running daemon and a bot, or an OpenAI-compatible model endpoint for the processing (see step 1).
- Optional media tools, detected on `PATH` and used when present: `yt-dlp` (online video and audio), `ffmpeg` (frames and audio), transcription through the shared [voice](voice.md) module, `pdftotext` and `pdftoppm` (PDF text and pages), `unzip` (DOCX, EPUB). `hespa playbook list` and `hespa doctor` show which are available. `hespa onboard` offers to install them.

## Steps

1. **Choose who processes the sources** (optional). By default a Hespa bot does the work (`--bot`, or `[playbooks] default_bot`). To use a local or cloud model directly instead, configure any OpenAI-compatible endpoint (Ollama, LM Studio, vLLM, llama.cpp, oMLX or a cloud API) in `~/.config/hespa/config.toml`:

   ```toml
   [playbooks]
   default_lang = "en"
   # default_bot = "coder"

   [playbooks.llm]
   base_url = "http://127.0.0.1:11434/v1"
   model = "your-model-id"
   # api_key_env = "PLAYBOOK_LLM_API_KEY"
   supports_vision = true          # send video frames and PDF pages as images
   max_frames_per_chapter = 8
   ```

2. **Create a playbook:**

   ```bash
   hespa playbook init rust
   ```

   Playbooks live in `<data_dir>/playbooks/<name>/`.

3. **Ingest sources** one at a time, or queue many:

   ```bash
   hespa playbook ingest rust https://example.com/async-rust-article
   hespa playbook ingest rust ./architecture.pdf --bot coder
   hespa playbook ingest rust session:1a2b3c4d-…          # a past Hespa session

   hespa playbook queue add rust https://example.com/talk ./notes.pdf
   hespa playbook queue run rust --synthesize
   ```

   `--text-only` skips frame and page rendering; `--lang` sets the output language.

4. **Write the handbook.** Synthesis produces `PLAYBOOK.md` plus topic guides that emerge from the sources:

   ```bash
   hespa playbook synthesize rust
   hespa playbook synthesize rust --topic concurrency
   ```

5. **Use it:**

   ```bash
   hespa playbook search rust "async mutex" --context
   hespa playbook consult rust "How should we structure SQLite WAL checkpoints?"
   hespa playbook contribute rust "Avoid holding std::sync::Mutex across await" \
     "Use tokio::sync::Mutex or drop guards before awaiting." --tag async --stack rust
   ```

   `consult` answers strictly from retrieved chapters and cites them.

TUI: `/playbooks` opens the Playbooks view. Web PWA: Playbooks view (`/playbooks`).

## Let bots use playbooks

- Every session can call the MCP tools `playbook_list`, `playbook_search`, `playbook_read` and `playbook_contribute`, so an agent can look up and record lessons while coding.
- List the playbooks relevant to a repository in its `.hespa.toml`; coding agents in that repository get them as `playbook_search` hints:

  ```toml
  playbooks = ["rust", "postgres"]
  ```

- Keep a playbook growing with a routine: `hespa job create --bot coder --name rust-queue --kind cron --spec "0 3 * * *" --action playbook-queue --playbook rust`.

## How it works

- Sources are split into chapters and stored with an SQLite FTS5 index; search ranks chapters with BM25.
- Fetching web sources resolves the host once and refuses private and loopback addresses. Set `[network] fetch_via_proxy = true` to go through the system HTTPS proxy instead (this disables the address pinning).
- Nothing is uploaded anywhere except to the model endpoint or engine you chose.

## See also

- [`hespa playbook`](../reference/cli.md#hespa-playbook)
- [Harness-MCP tools](../reference/mcp-tools.md)
- [.hespa.toml reference](../reference/hespa-toml.md)
- [Recipes](../recipes/index.md#local-model-for-playbooks)
