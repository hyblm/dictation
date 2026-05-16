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
cargo run
```

Pass `--quiet` to suppress Whisper's diagnostic output:

```bash
cargo run -- --quiet
```

By default, this uses `default_model` from the config file. You can override it by passing a model name:

```bash
cargo run -- ggml-tiny.en.bin
```

Relative model paths are resolved against the models directory. Absolute paths still work.

Recording continues until you press any key.

Audio capture uses `cpal`, then writes a 16 kHz mono 16-bit WAV for Whisper.

## Transcribe an existing file

Existing files must be passed with `--file`:

```bash
cargo run -- --file dictation.wav ggml-tiny.en.bin
```

Input WAVs must be 16 kHz, mono, 16-bit PCM. Convert existing audio with:

```bash
ffmpeg -i input.mp3 -ar 16000 -ac 1 -sample_fmt s16 dictation.wav
```
