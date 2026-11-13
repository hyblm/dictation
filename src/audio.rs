use std::error::Error;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::session::State;

pub const SAMPLE_RATE: u32 = 16_000;

/// Starting capture and finishing it are separate operations so the caller can
/// load a model concurrently, without callbacks or optional loader handles.
pub struct Capture {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    sample_rate: u32,
    state: Arc<State>,
}

impl Capture {
    pub fn start(state: Arc<State>) -> Result<Self, Box<dyn Error>> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("no default input device available")?;
        let config = device.default_input_config()?;
        let sample_rate = config.sample_rate();
        let format = config.sample_format();
        let config = config.into();
        let samples = Arc::new(Mutex::new(Vec::new()));
        let stream = match format {
            cpal::SampleFormat::F32 => {
                build_stream::<f32>(&device, &config, samples.clone(), state.clone())
            }
            cpal::SampleFormat::I16 => {
                build_stream::<i16>(&device, &config, samples.clone(), state.clone())
            }
            cpal::SampleFormat::U16 => {
                build_stream::<u16>(&device, &config, samples.clone(), state.clone())
            }
            format => return Err(format!("unsupported input sample format: {format:?}").into()),
        }?;
        stream.play()?;
        Ok(Self {
            stream,
            samples,
            sample_rate,
            state,
        })
    }

    /// Wait for the second shortcut press, release the microphone, then save.
    pub fn finish(self, path: &Path) -> Result<Instant, Box<dyn Error>> {
        let Self {
            stream,
            samples,
            sample_rate,
            state,
        } = self;
        while !state.should_stop() {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(stream);
        let stopped_at = Instant::now();
        state.begin_processing();
        let samples = samples
            .lock()
            .map_err(|_| "recorded samples lock poisoned")?;
        write_wav(path, &resample_linear(&samples, sample_rate, SAMPLE_RATE))?;
        Ok(stopped_at)
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
    state: Arc<State>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = config.channels as usize;
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            if let Ok(mut samples) = samples.lock() {
                let rms = append_mono(&mut samples, data, channels);
                // Positive floats sort by their bits. Retain the strongest
                // callback until the indicator consumes the meter.
                state
                    .level
                    .fetch_max(rms.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            }
        },
        |error| eprintln!("audio input error: {error}"),
        None,
    )
}

fn append_mono<T>(samples: &mut Vec<f32>, data: &[T], channels: usize) -> f32
where
    T: cpal::Sample,
    f32: cpal::FromSample<T>,
{
    let mut energy = 0.0;
    let mut frames = 0;
    for frame in data.chunks(channels) {
        let mono = frame
            .iter()
            .map(|sample| sample.to_sample::<f32>())
            .sum::<f32>()
            / channels as f32;
        samples.push(mono);
        energy += mono * mono;
        frames += 1;
    }
    (energy / frames.max(1) as f32).sqrt()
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

fn write_wav(path: &Path, samples: &[f32]) -> Result<(), Box<dyn Error>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_mixes_channels_and_normalizes_supported_sample_formats() {
        let mut samples = Vec::new();
        let rms = append_mono(&mut samples, &[1.0_f32, -1.0, 0.5, 0.5], 2);
        assert_eq!(samples, [0.0, 0.5]);
        assert_eq!(rms, 0.125_f32.sqrt());
        assert_eq!(append_mono(&mut samples, &[i16::MIN; 2], 2), 1.0);
        assert_eq!(samples[2], -1.0);
        assert!(append_mono(&mut samples, &[0_u16, u16::MAX], 2) < 0.00002);
        assert_eq!(append_mono(&mut samples, &[] as &[f32], 2), 0.0);
    }

    #[test]
    fn saved_audio_is_clipped_mono_16_bit_pcm_at_whisper_sample_rate() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "dictation-audio-{}-{unique}.wav",
            std::process::id()
        ));
        write_wav(&path, &[-2.0, 0.0, 2.0]).unwrap();
        let mut reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        let samples: Vec<i16> = reader.samples().collect::<Result<_, _>>().unwrap();
        drop(reader);
        std::fs::remove_file(path).unwrap();
        assert_eq!(spec.sample_rate, SAMPLE_RATE);
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);
        assert_eq!(samples, [-32767, 0, 32767]);
    }

    #[test]
    fn resampling_preserves_empty_and_same_rate_audio() {
        assert!(resample_linear(&[], 48_000, SAMPLE_RATE).is_empty());
        assert_eq!(
            resample_linear(&[0.2, -0.4], SAMPLE_RATE, SAMPLE_RATE),
            [0.2, -0.4]
        );
    }

    #[test]
    fn resampling_uses_linear_interpolation_and_holds_the_last_sample() {
        assert_eq!(
            resample_linear(&[0.0, 1.0], 8_000, SAMPLE_RATE),
            [0.0, 0.5, 1.0, 1.0]
        );
        assert_eq!(
            resample_linear(&[0.0, 0.5, 1.0, 0.5], 32_000, SAMPLE_RATE),
            [0.0, 1.0]
        );
    }
}
