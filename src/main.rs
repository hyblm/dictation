use std::error::Error;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::Local;
use pico_args::Arguments;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const USAGE: &str = "usage: dictation [--file <audio.wav>] [--seconds <n>] <model.gguf|model.bin>";

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse()?;

    let wav = match cli.file {
        Some(file) => file,
        None => {
            let out = timestamped_wav_name();
            match cli.seconds {
                Some(seconds) => {
                    eprintln!("Recording {seconds}s to {}...", out.display());
                    record_with_arecord(Some(seconds), &out)?;
                }
                None => {
                    eprintln!("Recording to {}... press any key to stop.", out.display());
                    record_with_arecord(None, &out)?;
                }
            }
            out
        }
    };

    let text = transcribe(&cli.model, &wav)?;
    println!("{}", text.trim());
    Ok(())
}

struct Cli {
    model: PathBuf,
    file: Option<PathBuf>,
    seconds: Option<u64>,
}

impl Cli {
    fn parse() -> Result<Self, Box<dyn Error>> {
        let mut args = Arguments::from_env();

        if args.contains(["-h", "--help"]) {
            println!("{USAGE}");
            std::process::exit(0);
        }

        let file = args.opt_value_from_str("--file")?;
        let seconds = args.opt_value_from_str("--seconds")?;
        let model = args.free_from_str().map_err(|_| USAGE)?;
        let remaining = args.finish();

        if !remaining.is_empty() {
            return Err(format!("unexpected argument(s): {:?}\n{USAGE}", remaining).into());
        }

        Ok(Self {
            model,
            file,
            seconds,
        })
    }
}

fn timestamped_wav_name() -> PathBuf {
    format!("dictation-{}.wav", Local::now().format("%Y-%m-%d_%H-%M-%S")).into()
}

fn record_with_arecord(seconds: Option<u64>, out: &Path) -> Result<(), Box<dyn Error>> {
    let mut command = Command::new("arecord");
    command.args(["-q", "-f", "S16_LE", "-r", "16000", "-c", "1"]);

    let duration;
    if let Some(seconds) = seconds {
        duration = seconds.to_string();
        command.args(["-d", &duration]);
    }

    let mut child = command.arg(out).spawn()?;

    if seconds.is_none() {
        wait_for_keypress()?;
        stop_arecord(child.id())?;
    }

    let status = child.wait()?;
    if !status.success() && seconds.is_some() {
        return Err(
            "arecord failed; install alsa-utils or record a 16 kHz mono WAV another way".into(),
        );
    }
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

fn stop_arecord(pid: u32) -> Result<(), Box<dyn Error>> {
    let result = unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) };
    if result == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn transcribe(
    model_path: impl AsRef<Path>,
    wav_path: impl AsRef<Path>,
) -> Result<String, Box<dyn Error>> {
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
