use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dictation::AppDirs;
use pico_args::Arguments;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

mod audio;
mod indicator;
mod session;
use audio::Capture;
use indicator::Indicator;
use session::Session;

const USAGE: &str =
    "usage: dictation [--quiet] [--timings] [--file <audio.wav>] [model.gguf|model.bin]";
const DEFAULT_MODEL: &str = "ggml-tiny.en.bin";

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse()?;

    if cli.quiet {
        whisper_rs::install_logging_hooks();
    }

    if let Some(wav) = &cli.file {
        let (_, model) = model_path(&cli)?;
        let mut prepared = prepare_model(&model)?;
        return transcribe_and_print(&mut prepared, wav, cli.timings, None);
    }

    // A notifier exits before config, microphone or model work.
    let Some(session) = Session::start_or_notify()? else {
        return Ok(());
    };
    dictate(&cli, session)
}

fn dictate(cli: &Cli, session: Session) -> Result<(), Box<dyn Error>> {
    let (dirs, model) = model_path(cli)?;
    let format = format_description::parse("[year]-[month]-[day]_[hour]-[minute]-[second]")?;
    let timestamp = OffsetDateTime::now_local()?.format(&format)?;
    let wav = dirs
        .recordings()?
        .join(format!("dictation-{timestamp}.wav"));
    let state = session.state();
    let _indicator = Indicator::open(state.clone());
    eprintln!(
        "Recording to {}... run dictation again to finish.",
        wav.display()
    );

    let capture = Capture::start(state)?;
    let (mut prepared, stopped_at) = std::thread::scope(|scope| {
        let loader = scope.spawn(|| prepare_model(&model));
        let recording = capture.finish(&wav);
        // Join even on capture/save errors. Model preparation never outlives a take.
        let loaded = loader.join();
        let stopped_at = recording?;
        let prepared = loaded.map_err(|_| "model loading thread panicked")??;
        Ok::<_, Box<dyn Error>>((prepared, stopped_at))
    })?;
    transcribe_and_print(&mut prepared, &wav, cli.timings, Some(stopped_at))
}

fn model_path(cli: &Cli) -> Result<(AppDirs, PathBuf), Box<dyn Error>> {
    let dirs = AppDirs::new()?;
    let config: Config = dirs.config("config.toml")?;
    let model = dirs.model_path(cli.model.as_deref().unwrap_or(&config.default_model));
    Ok((dirs, model))
}

fn transcribe_and_print(
    prepared: &mut PreparedModel,
    wav: &Path,
    timings: bool,
    stopped_at: Option<Instant>,
) -> Result<(), Box<dyn Error>> {
    let text = transcribe(prepared, wav)?;
    println!("{}", text.trim());
    if timings {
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
    if spec.sample_rate != audio::SAMPLE_RATE || spec.channels != 1 || spec.bits_per_sample != 16 {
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
