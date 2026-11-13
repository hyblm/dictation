use std::error::Error;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use pico_args::Arguments;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

const USAGE: &str =
    "usage: dictation [--quiet] [--timings] [--file <audio.wav>] [model.gguf|model.bin]";
const APP_DIR: &str = "dictation";
const DEFAULT_MODEL: &str = "ggml-tiny.en.bin";
const WHISPER_SAMPLE_RATE: u32 = 16_000;

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse()?;

    ensure_app_dirs()?;
    let config = load_or_create_config()?;

    let model = resolve_model_path(cli.model.as_deref().unwrap_or(&config.default_model));

    if cli.quiet {
        whisper_rs::install_logging_hooks();
    }

    let (mut prepared, wav, stopped_at) = match cli.file {
        Some(file) => (prepare_model(&model)?, file, None),
        None => {
            let out = timestamped_wav_path()?;
            eprintln!(
                "Recording to {}... close the stop-recording window to stop.",
                out.display()
            );
            let mut loader = None;
            let recording = record_with_cpal(&out, || {
                loader = Some(std::thread::spawn(move || prepare_model(&model)));
            });
            // Always join, including when recording fails, so model loading does
            // not outlive this operation.
            let loaded = loader.map(|loader| loader.join());
            let stopped_at = recording?;
            let loaded = loaded.ok_or("recording did not start model loading")?;
            let prepared = loaded.map_err(|_| "model loading thread panicked")??;
            (prepared, out, Some(stopped_at))
        }
    };

    let text = transcribe(&mut prepared, &wav)?;
    println!("{}", text.trim());
    if cli.timings {
        eprintln!(
            "{}",
            prepared
                .timings
                .report(stopped_at.map(|start| start.elapsed()))
        );
    }
    Ok(())
}

struct Cli {
    model: Option<PathBuf>,
    file: Option<PathBuf>,
    quiet: bool,
    timings: bool,
}

impl Cli {
    fn parse() -> Result<Self, Box<dyn Error>> {
        let mut args = Arguments::from_env();

        if args.contains(["-h", "--help"]) {
            println!("{USAGE}");
            std::process::exit(0);
        }

        let quiet = args.contains("--quiet");
        let timings = args.contains("--timings");
        let file = args.opt_value_from_str("--file")?;
        let model = args.opt_free_from_str()?;
        let remaining = args.finish();

        if !remaining.is_empty() {
            return Err(format!("unexpected argument(s): {:?}\n{USAGE}", remaining).into());
        }

        Ok(Self {
            model,
            file,
            quiet,
            timings,
        })
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct Config {
    default_model: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_model: PathBuf::from(DEFAULT_MODEL),
        }
    }
}

fn config_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(dirs::config_dir()
        .ok_or("could not determine XDG config directory")?
        .join(APP_DIR))
}

fn config_path() -> Result<PathBuf, Box<dyn Error>> {
    Ok(config_dir()?.join("config.toml"))
}

fn load_or_create_config() -> Result<Config, Box<dyn Error>> {
    let path = config_path()?;
    if !path.exists() {
        let config = Config::default();
        fs::write(&path, toml::to_string_pretty(&config)?)?;
        return Ok(config);
    }

    Ok(toml::from_str(&fs::read_to_string(path)?)?)
}

fn data_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(dirs::data_dir()
        .ok_or("could not determine XDG data directory")?
        .join(APP_DIR))
}

fn models_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(data_dir()?.join("models"))
}

fn recordings_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(data_dir()?.join("recordings"))
}

fn ensure_app_dirs() -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(config_dir()?)?;
    fs::create_dir_all(models_dir()?)?;
    fs::create_dir_all(recordings_dir()?)?;
    Ok(())
}

fn resolve_model_path(model: &Path) -> PathBuf {
    if model.is_absolute() || model.exists() {
        model.to_path_buf()
    } else {
        models_dir()
            .expect("XDG data directory should be available")
            .join(model)
    }
}

fn timestamped_wav_path() -> Result<PathBuf, Box<dyn Error>> {
    let format = format_description::parse("[year]-[month]-[day]_[hour]-[minute]-[second]")?;
    let timestamp = OffsetDateTime::now_local()?.format(&format)?;
    Ok(recordings_dir()?.join(format!("dictation-{timestamp}.wav")))
}

fn record_with_cpal(out: &Path, on_started: impl FnOnce()) -> Result<Instant, Box<dyn Error>> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or("no default input device available")?;
    let config = device.default_input_config()?;
    let sample_rate = config.sample_rate();
    let channels = config.channels() as usize;
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));

    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            build_input_stream::<f32, _>(&device, &config.into(), samples.clone(), channels, |s| s)
        }
        cpal::SampleFormat::I16 => {
            build_input_stream::<i16, _>(&device, &config.into(), samples.clone(), channels, |s| {
                s as f32 / i16::MAX as f32
            })
        }
        cpal::SampleFormat::U16 => {
            build_input_stream::<u16, _>(&device, &config.into(), samples.clone(), channels, |s| {
                (s as f32 - 32768.0) / 32768.0
            })
        }
        format => return Err(format!("unsupported input sample format: {format:?}").into()),
    }?;

    // Launch the stop control before capture and expensive model initialization.
    let mut stop = StopControl::open()?;
    stream.play()?;
    on_started();
    stop.wait()?;
    drop(stream);
    let stopped_at = Instant::now();

    let samples = samples
        .lock()
        .map_err(|_| "recorded samples lock poisoned")?;
    write_whisper_wav(
        out,
        &resample_linear(&samples, sample_rate, WHISPER_SAMPLE_RATE),
    )?;
    Ok(stopped_at)
}

fn build_input_stream<T, F>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
    channels: usize,
    convert: F,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
    F: Fn(T) -> f32 + Send + Copy + 'static,
{
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            if let Ok(mut samples) = samples.lock() {
                for frame in data.chunks(channels) {
                    let mono = frame.iter().copied().map(convert).sum::<f32>() / channels as f32;
                    samples.push(mono);
                }
            }
        },
        |err| eprintln!("audio input error: {err}"),
        None,
    )
}

fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() {
        return input.to_vec();
    }

    let output_len = input.len() * to_rate as usize / from_rate as usize;
    let ratio = from_rate as f64 / to_rate as f64;
    (0..output_len)
        .map(|i| {
            let pos = i as f64 * ratio;
            let index = pos.floor() as usize;
            let fraction = (pos - index as f64) as f32;
            let a = input[index];
            let b = input.get(index + 1).copied().unwrap_or(a);
            a + (b - a) * fraction
        })
        .collect()
}

fn write_whisper_wav(path: &Path, samples: &[f32]) -> Result<(), Box<dyn Error>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: WHISPER_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for sample in samples {
        writer.write_sample((sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)?;
    }
    writer.finalize()?;
    Ok(())
}

struct StopControl {
    window: Option<std::process::Child>,
}

impl StopControl {
    fn open() -> Result<Self, Box<dyn Error>> {
        if Command::new("zenity")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
        {
            let window = Command::new("zenity")
                .args([
                    "--info",
                    "--title=Dictation",
                    "--text=Recording… press Enter or click Stop to finish.",
                    "--ok-label=Stop",
                    "--width=320",
                ])
                .spawn()?;
            return Ok(Self {
                window: Some(window),
            });
        }

        eprintln!("zenity not found; press any key in this terminal to stop.");
        Ok(Self { window: None })
    }

    fn wait(&mut self) -> Result<(), Box<dyn Error>> {
        if let Some(window) = &mut self.window {
            window.wait()?;
            return Ok(());
        }

        Command::new("stty").args(["raw", "-echo"]).status()?;
        let mut byte = [0];
        let result = io::stdin().read_exact(&mut byte);
        Command::new("stty").args(["sane"]).status()?;
        result?;
        eprintln!();
        Ok(())
    }
}

impl Drop for StopControl {
    fn drop(&mut self) {
        // Do not leave a recording window behind if starting capture fails.
        if let Some(window) = &mut self.window {
            let _ = window.kill();
            let _ = window.wait();
        }
    }
}

struct PreparedModel {
    // WhisperState keeps the model context alive internally.
    state: WhisperState,
    timings: Timings,
}

#[derive(Default)]
struct Timings {
    model_load: Duration,
    state_creation: Duration,
    audio_read: Duration,
    inference: Duration,
}

impl Timings {
    fn report(&self, post_stop: Option<Duration>) -> String {
        let mut report = format!(
            "Timings: model load {:.3}s; state creation {:.3}s; WAV read/convert {:.3}s; inference {:.3}s",
            self.model_load.as_secs_f64(),
            self.state_creation.as_secs_f64(),
            self.audio_read.as_secs_f64(),
            self.inference.as_secs_f64(),
        );
        if let Some(elapsed) = post_stop {
            report.push_str(&format!("; post-Stop total {:.3}s", elapsed.as_secs_f64()));
        }
        report
    }
}

fn prepare_model(model_path: &Path) -> Result<PreparedModel, whisper_rs::WhisperError> {
    let started = Instant::now();
    let ctx = WhisperContext::new_with_params(
        model_path.to_string_lossy().as_ref(),
        WhisperContextParameters::default(),
    )?;
    let model_load = started.elapsed();
    let started = Instant::now();
    let state = ctx.create_state()?;
    Ok(PreparedModel {
        state,
        timings: Timings {
            model_load,
            state_creation: started.elapsed(),
            ..Timings::default()
        },
    })
}

fn transcribe(
    prepared: &mut PreparedModel,
    wav_path: impl AsRef<Path>,
) -> Result<String, Box<dyn Error>> {
    let state = &mut prepared.state;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(std::thread::available_parallelism()?.get() as i32);
    params.set_language(Some("en"));
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);

    let started = Instant::now();
    let mut reader = hound::WavReader::open(wav_path)?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 || spec.channels != 1 || spec.bits_per_sample != 16 {
        return Err(format!(
            "expected 16 kHz mono 16-bit WAV, got {} Hz, {} channel(s), {} bits",
            spec.sample_rate, spec.channels, spec.bits_per_sample
        )
        .into());
    }

    let samples: Vec<i16> = reader.samples::<i16>().collect::<Result<_, _>>()?;
    let mut audio = vec![0.0f32; samples.len()];
    whisper_rs::convert_integer_to_float_audio(&samples, &mut audio)?;
    prepared.timings.audio_read = started.elapsed();

    let started = Instant::now();
    state.full(params, &audio)?;
    prepared.timings.inference = started.elapsed();

    let mut text = String::new();
    for segment in state.as_iter() {
        text.push_str(&segment.to_string());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_report_includes_stage_durations_and_optional_post_stop_total() {
        let timings = Timings {
            model_load: Duration::from_millis(1200),
            state_creation: Duration::from_millis(300),
            audio_read: Duration::from_millis(10),
            inference: Duration::from_millis(800),
        };
        let stages = "Timings: model load 1.200s; state creation 0.300s; WAV read/convert 0.010s; inference 0.800s";
        assert_eq!(timings.report(None), stages);
        assert_eq!(
            timings.report(Some(Duration::from_millis(950))),
            format!("{stages}; post-Stop total 0.950s")
        );
    }
}
