# dictation

Tiny local dictation/transcription CLI using `whisper-rs`.

## Get a local Whisper model

Download a whisper.cpp model, for example:

```bash
mkdir -p models
curl -L -o models/ggml-base.en.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin
```

Use `tiny.en` for faster/lower accuracy, `small.en` for better accuracy.

## Dictate

Default mode records audio, saves it to a human-readable timestamped file like
`dictation-2026-05-15_14-30-00.wav`, then immediately feeds it to the model:

```bash
cargo run -- models/ggml-base.en.bin
```

Recording continues until you press any key. To record for a fixed duration instead:

```bash
cargo run -- --seconds 10 models/ggml-base.en.bin
```

On Linux this uses `arecord` from `alsa-utils` and records a 16 kHz mono 16-bit WAV.

## Transcribe an existing file

Existing files must be passed with `--file`:

```bash
cargo run -- --file dictation.wav models/ggml-base.en.bin
```

Input WAVs must be 16 kHz, mono, 16-bit PCM. Convert existing audio with:

```bash
ffmpeg -i input.mp3 -ar 16000 -ac 1 -sample_fmt s16 dictation.wav
```
