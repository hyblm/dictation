# dictation

Tiny local dictation/transcription CLI using `whisper-rs`.

## Data directories

Config lives under the XDG config directory, and models and recordings live under the XDG data directory:

```text
$XDG_CONFIG_HOME/dictation/config.toml
```

The config file is created automatically with:

```toml
default_model = "ggml-tiny.en.bin"
```


```text
$XDG_DATA_HOME/dictation/models
$XDG_DATA_HOME/dictation/recordings
```

If `XDG_DATA_HOME` is unset, this is usually:

```text
~/.local/share/dictation/models
~/.local/share/dictation/recordings
```

## Get a local Whisper model

Download a whisper.cpp model, for example:

```bash
mkdir -p ~/.local/share/dictation/models
curl -L -o ~/.local/share/dictation/models/ggml-tiny.en.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.en.bin
```

Use `tiny.en` for faster/lower accuracy, `base.en` or `small.en` for better accuracy.

## Dictate

Default mode records audio to a human-readable timestamped file in the recordings directory, then immediately feeds it to the model:

```bash
cargo run --bin dictation
```

Pass `--quiet` to suppress Whisper's diagnostic output:

```bash
cargo run --bin dictation -- --quiet
```

By default, this uses `default_model` from the config file. You can override it by passing a model name:

```bash
cargo run --bin dictation -- ggml-tiny.en.bin
```

Relative model paths are resolved against the models directory. Absolute paths still work.

Recording continues until you press any key.

Audio capture uses `cpal`, then writes a 16 kHz mono 16-bit WAV for Whisper.

## Cleanup binary

This crate also builds a separate `cleanup` binary. It reads a transcript on stdin and writes the cleaned text to stdout:

```bash
printf 'hello this is a test' | cargo run --bin cleanup -- --model ~/.local/share/dictation/models/Qwen2.5-1.5B-Instruct-Q4_K_M.gguf
```

Cleanup is a separate step; `dictation` does not run it automatically. The cleanup
binary creates `$XDG_CONFIG_HOME/dictation/cleanup.toml` with:

```toml
default_cleanup_model = "Qwen2.5-1.5B-Instruct-Q4_K_M.gguf"
```

Relative cleanup model paths are resolved against the same models directory.

## Transcribe an existing file

Existing files must be passed with `--file`:

```bash
cargo run --bin dictation -- --file dictation.wav ggml-tiny.en.bin
```

Input WAVs must be 16 kHz, mono, 16-bit PCM. Convert existing audio with:

```bash
ffmpeg -i input.mp3 -ar 16000 -ac 1 -sample_fmt s16 dictation.wav
```
