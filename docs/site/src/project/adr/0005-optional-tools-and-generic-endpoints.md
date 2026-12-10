# ADR 0005: Optional tools via PATH, local models via OpenAI-compatible endpoints

**Status:** Accepted

## Context

Many features use external programs (`gh`, `tailscale`, `docker`/`podman`, `ffmpeg`,
`yt-dlp`, `whisper-cli`, `pdftotext`) or local language models. Hard dependencies would
make Hespa fragile and tie it to one machine or vendor.

## Decision

External programs are detected on `PATH` at runtime. When one is missing, the feature
explains what to install and everything else keeps working. Local or alternative models
are configured as a generic OpenAI-compatible endpoint (`base_url`, `model`, optional API
key variable), which covers Ollama, LM Studio, vLLM, llama.cpp and cloud APIs alike.

## Consequences

- No personal paths, model names or machine assumptions in code or defaults.
- `hespa doctor` and the catalog show what is available on the current host.
