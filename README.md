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

Run the same command a second time to finish the current recording and start
transcription. Bind your compositor shortcut to the installed `dictation` binary:
the first press starts recording, and the second tells that process to finish.
There is no cancel action. Further presses during transcription report that it is
busy instead of opening another microphone stream. Transcribed text is printed to
the **first process's stdout**, not the second invocation's stdout.

On Linux/Wayland compositors supporting `wlr-layer-shell` (including River and
Sway), a tiny dark capsule appears at the bottom center of the screen. It contains
only a microphone-driven waveform: no timer, text or buttons. During transcription,
the waveform becomes a gentle processing animation. It disappears when the command
finishes, including on errors.

The indicator is drawn directly into a shared-memory buffer, with no GTK, fonts,
CSS or GPU renderer. It takes no keyboard focus, is entirely click-through, and
does not reserve desktop space. If Wayland or layer-shell is unavailable, dictation
continues without the visual indicator; the same command still stops recording.

Shortcut control uses a private Unix socket under
`$XDG_RUNTIME_DIR/dictation/session.sock`. `XDG_RUNTIME_DIR` is required in recording
mode, as it normally is in a Linux desktop session. A process lock covers recording
and transcription; a stale socket from a crash is recovered on the next launch.
`--file` remains a separate one-shot operation and does not toggle a live recording.

The Whisper model and inference state are prepared in the background while recording.
After recording stops, transcription reuses both; if preparation has not finished
yet, it waits for it. This reduces the post-recording wait without changing the model
or decoding settings.

Audio capture uses `cpal`, then writes a 16 kHz mono 16-bit WAV for Whisper.

### Measure transcription latency

Use a release build and `--timings` to print performance measurements to stderr,
leaving stdout as just the transcript:

```bash
cargo run --release --bin dictation -- --quiet --timings
```

The report includes model loading, inference-state creation, WAV reading/conversion,
and inference. Recording mode also reports the total time from capture stopping to
printing the transcript, including resampling/WAV writing and any remaining model
preparation. Stage durations overlap recording, so they should not be added together
to estimate the post-Stop wait. With `--file`, no post-Stop total is reported.
`--timings` works with or without `--quiet`.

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

## Code layout and checks

- `src/main.rs` coordinates recording, model preparation, transcription and output.
- `src/audio.rs` owns microphone capture, mono conversion, resampling and WAV writing.
- `src/session.rs` owns the process lock, shortcut socket and recording/processing state.
- `src/indicator.rs` renders that state without participating in recording control.
- `src/lib.rs` shares directory, config and model-path handling with `src/bin/cleanup.rs`.

Capture starts before scoped background model preparation. Session control and the
indicator have independent workers so shortcuts remain responsive during inference,
and a display failure cannot interrupt recording. There is no async runtime.

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

The normal tests need neither a microphone nor a model. To also exercise the real
Wayland indicator (still without capturing audio), run:

```bash
cargo test --bin dictation wayland_indicator_lifecycle -- --ignored --nocapture
```
