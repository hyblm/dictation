use std::error::Error;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use pico_args::Arguments;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const USAGE: &str = "usage: dictation [--quiet] [--file <audio.wav>] [model.gguf|model.bin]";
const APP_DIR: &str = "dictation";
const DEFAULT_MODEL: &str = "ggml-tiny.en.bin";
const WHISPER_SAMPLE_RATE: u32 = 16_000;

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse()?;

    ensure_app_dirs()?;
    let config = load_or_create_config()?;

    let model = resolve_model_path(cli.model.unwrap_or(config.default_model));

    let wav = match cli.file {
        Some(file) => file,
        None => {
            let out = timestamped_wav_path()?;
            eprintln!("Recording to {}... press any key to stop.", out.display());
            record_with_cpal(&out)?;
            out
        }
    };

    let text = transcribe(&model, &wav, cli.quiet)?;
    println!("{}", text.trim());
    Ok(())
}

struct Cli {
    model: Option<PathBuf>,
    file: Option<PathBuf>,
    quiet: bool,
}

impl Cli {
    fn parse() -> Result<Self, Box<dyn Error>> {
        let mut args = Arguments::from_env();

        if args.contains(["-h", "--help"]) {
            println!("{USAGE}");
            std::process::exit(0);
        }

        let quiet = args.contains("--quiet");
        let file = args.opt_value_from_str("--file")?;
        let model = args.opt_free_from_str()?;
        let remaining = args.finish();

        if !remaining.is_empty() {
            return Err(format!("unexpected argument(s): {:?}\n{USAGE}", remaining).into());
        }

        Ok(Self { model, file, quiet })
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

fn resolve_model_path(model: PathBuf) -> PathBuf {
    if model.is_absolute() || model.exists() {
        model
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

fn record_with_cpal(out: &Path) -> Result<(), Box<dyn Error>> {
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

    stream.play()?;
    wait_for_keypress()?;
    drop(stream);

    let samples = samples
        .lock()
        .map_err(|_| "recorded samples lock poisoned")?;
    write_whisper_wav(
        out,
        &resample_linear(&samples, sample_rate, WHISPER_SAMPLE_RATE),
    )?;
    Ok(())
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

fn wait_for_keypress() -> Result<(), Box<dyn Error>> {
    Command::new("stty").args(["raw", "-echo"]).status()?;
    let mut byte = [0];
    let result = io::stdin().read_exact(&mut byte);
    Command::new("stty").args(["sane"]).status()?;
    result?;
    eprintln!();
    Ok(())
}

fn transcribe(
    model_path: impl AsRef<Path>,
    wav_path: impl AsRef<Path>,
    quiet: bool,
) -> Result<String, Box<dyn Error>> {
    if quiet {
        whisper_rs::install_logging_hooks();
    }

    let ctx = WhisperContext::new_with_params(
        model_path.as_ref().to_string_lossy().as_ref(),
        WhisperContextParameters::default(),
    )?;

    let mut state = ctx.create_state()?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(std::thread::available_parallelism()?.get() as i32);
    params.set_language(Some("en"));
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);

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

    state.full(params, &audio)?;

    let mut text = String::new();
    for segment in state.as_iter() {
        text.push_str(&segment.to_string());
    }
    Ok(text)
}
