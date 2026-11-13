use std::error::Error;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{AddBos, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use pico_args::Arguments;
use serde::{Deserialize, Serialize};

const USAGE: &str = "usage: cleanup [--model <model.gguf>]";
const APP_DIR: &str = "dictation";
const DEFAULT_CLEANUP_MODEL: &str = "Qwen2.5-1.5B-Instruct-Q4_K_M.gguf";

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = Arguments::from_env();
    if args.contains(["-h", "--help"]) {
        println!("{USAGE}");
        return Ok(());
    }

    let cli_model = args.opt_value_from_str::<_, PathBuf>("--model")?;
    let remaining = args.finish();
    if !remaining.is_empty() {
        return Err(format!("unexpected argument(s): {:?}\n{USAGE}", remaining).into());
    }

    ensure_app_dirs()?;
    let config = load_or_create_config()?;
    let model = resolve_model_path(
        cli_model
            .as_deref()
            .unwrap_or(&config.default_cleanup_model),
    );

    let mut transcript = String::new();
    io::stdin().read_to_string(&mut transcript)?;
    println!("{}", cleanup_transcript(&transcript, model)?.trim());
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
struct Config {
    default_cleanup_model: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_cleanup_model: PathBuf::from(DEFAULT_CLEANUP_MODEL),
        }
    }
}

fn config_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(dirs::config_dir()
        .ok_or("could not determine XDG config directory")?
        .join(APP_DIR))
}

fn config_path() -> Result<PathBuf, Box<dyn Error>> {
    Ok(config_dir()?.join("cleanup.toml"))
}

fn data_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(dirs::data_dir()
        .ok_or("could not determine XDG data directory")?
        .join(APP_DIR))
}

fn models_dir() -> Result<PathBuf, Box<dyn Error>> {
    Ok(data_dir()?.join("models"))
}

fn ensure_app_dirs() -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(config_dir()?)?;
    fs::create_dir_all(models_dir()?)?;
    Ok(())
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

fn resolve_model_path(model: &Path) -> PathBuf {
    if model.is_absolute() || model.exists() {
        model.to_path_buf()
    } else {
        models_dir()
            .expect("XDG data directory should be available")
            .join(model)
    }
}

fn cleanup_transcript(text: &str, model_path: PathBuf) -> Result<String, Box<dyn Error>> {
    let backend = LlamaBackend::init()?;
    let model = LlamaModel::load_from_file(&backend, model_path, &LlamaModelParams::default())?;
    let mut context = model.new_context(&backend, LlamaContextParams::default())?;
    let prompt = format!(
        "<|im_start|>system\nYou clean up dictation transcripts. Fix punctuation, capitalization, spacing, grammar and obvious speech-recognition errors. Make sure each sentence is clear. remove pauses and filler words. Output only the cleaned transcript.<|im_end|>\n<|im_start|>user\n{text}<|im_end|>\n<|im_start|>assistant\n"
    );

    let prompt_tokens = model.str_to_token(&prompt, AddBos::Always)?;
    let mut batch = LlamaBatch::new(prompt_tokens.len().max(1), 1);
    batch.add_sequence(&prompt_tokens, 0, false)?;
    context.decode(&mut batch)?;

    let mut sampler = LlamaSampler::greedy();
    let mut decoder = encoding_rs::UTF_8.new_decoder();
    let mut cleaned = String::new();
    let mut n_past = prompt_tokens.len() as i32;

    for _ in 0..256 {
        let token = sampler.sample(&context, -1);
        if model.is_eog_token(token) {
            break;
        }

        cleaned.push_str(&model.token_to_piece(token, &mut decoder, false, None)?);
        sampler.accept(token);

        let mut batch = LlamaBatch::new(1, 1);
        batch.add(token, n_past, &[0], true)?;
        context.decode(&mut batch)?;
        n_past += 1;
    }

    Ok(cleaned)
}
