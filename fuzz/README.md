# Fuzz targets

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) (libFuzzer) targets for the
parsers that take untrusted input. This crate is **not** a workspace member: `cargo
build`, `cargo test`, `make check` and CI never build it. The always-on coverage for the
same parsers lives in the property tests (`proptest`, see CONTRIBUTING.md); fuzzing is
for longer local runs.

| Target | Input |
| --- | --- |
| `engine_lines` | engine stdout through the Claude, Codex (app-server and exec), Gemini, Antigravity and ACP parsers and mappers |
| `config_toml` | `config.toml` (full schema incl. `[[routes]]`) and `deliver_to` lists, with a render/parse round trip |
| `chat_commands` | Telegram / Slack / Discord command parsing, mention stripping, permission-button payloads and message splitting (first byte = chunk limit) |

```sh
cargo install cargo-fuzz                      # once; needs a nightly toolchain
cd fuzz
mkdir -p corpus/engine_lines && cp ../crates/hespa-engine/tests/fixtures/*.jsonl corpus/engine_lines/
cargo +nightly fuzz run engine_lines corpus/engine_lines -- -max_total_time=300
cargo +nightly fuzz run config_toml -- -max_total_time=300
cargo +nightly fuzz run chat_commands -- -max_total_time=300
```

A crash is saved under `fuzz/artifacts/<target>/`; reproduce it with
`cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>`. Fix the bug and add the
input as a regular unit test next to the parser (the corpus, artifacts and `Cargo.lock`
here are not committed).
