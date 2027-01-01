mod app;
mod asr;
mod audio;
mod config;
mod history;
mod hotkey;
mod inject;
mod mem;
mod post_process;
mod startup;
mod ui;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "tinyflow",
    about = "100% local Windows speech-to-text dictation powered by Telegram's TinyASR"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the background tray app, pill overlay, and global D+F dictation hook (default)
    Run {
        /// Open the TinyFlow Manager window immediately at launch
        #[arg(long)]
        open_ui: bool,
    },
    /// Launch TinyFlow and open the Management UI window immediately
    Ui,
    /// Manage local TinyASR language packs
    Models {
        #[command(subcommand)]
        action: ModelCommands,
    },
    /// Record from the default microphone for N seconds and print transcription
    TestMic {
        #[arg(short, long, default_value_t = 5)]
        seconds: u64,
    },
    /// Print paths to config, models, and history files
    Paths,
}

#[derive(Subcommand)]
enum ModelCommands {
    /// List TinyASR model packs compatible with this build
    List,
    /// Download and install a language pack (e.g. en-ru-uk, hi-mr-ur) or --defaults
    Pull {
        /// Pack name or language code (omit when using --defaults)
        pack: Option<String>,
        /// Download default pack (en-ru-uk) and silero-vad
        #[arg(long)]
        defaults: bool,
        /// Also download tinylid (~4 MiB) for multi-pack language auto-detection
        #[arg(long)]
        with_lid: bool,
    },
    /// Remove an installed model pack from disk
    Remove { pack: String },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let (paths, cfg) = app::ensure_paths_and_config()?;

    match cli.command.unwrap_or(Commands::Run { open_ui: false }) {
        Commands::Run { open_ui } => app::run_app(paths, cfg, open_ui),
        Commands::Ui => app::run_app(paths, cfg, true),
        Commands::Models { action } => match action {
            ModelCommands::List => {
                let packs = asr::models::resolve_all_packs(&paths.models_dir)?;
                println!(
                    "TinyASR v{} packs (storage: {}):",
                    tinyasr::version(),
                    paths.models_dir.display()
                );
                for p in packs {
                    let status = if p.is_installed() { "[installed]" } else { "[available]" };
                    let kind = if p.is_helper { "helper" } else { "asr   " };
                    println!(
                        "  {status:<11} {kind} {:<24} langs: {}",
                        p.pack_name,
                        p.languages.join(", ")
                    );
                }
                Ok(())
            }
            ModelCommands::Pull {
                pack,
                defaults,
                with_lid,
            } => {
                if defaults || pack.is_none() {
                    asr::models::pull_defaults(
                        &paths.models_dir,
                        &cfg.models.default_pack,
                        with_lid,
                    )?;
                }
                if let Some(name) = pack {
                    asr::models::pull_pack(&paths.models_dir, &name)?;
                    if with_lid {
                        asr::models::pull_pack(&paths.models_dir, asr::models::LID_KEY)?;
                    }
                }
                Ok(())
            }
            ModelCommands::Remove { pack } => asr::models::remove_pack(&paths.models_dir, &pack),
        },
        Commands::TestMic { seconds } => app::run_mic_test(&paths, &cfg, seconds),
        Commands::Paths => {
            println!("Config : {}", paths.config_file.display());
            println!("Models : {}", paths.models_dir.display());
            println!("History: {}", paths.history_file.display());
            Ok(())
        }
    }
}
