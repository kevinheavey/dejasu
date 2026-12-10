mod audit;
mod facts;
mod integer;
mod report;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, ValueEnum};

#[derive(Parser)]
#[command(
    about = "Find Rust parameters with proven values and Option or Result returns that may be simplified"
)]
struct Args {
    /// Cargo manifest to audit
    #[arg(long, default_value = "Cargo.toml")]
    manifest_path: PathBuf,
    /// Also check this standalone Cargo workspace
    #[arg(long)]
    extra_manifest: Vec<PathBuf>,
    /// Compilation target to check, repeat to combine targets (default: host)
    #[arg(long)]
    target: Vec<String>,
    /// Check Cargo test targets
    #[arg(long)]
    tests: bool,
    /// Check libraries, binaries, tests, examples, and benches
    #[arg(long)]
    all_targets: bool,
    /// Repeat to combine feature profiles (default: all three)
    #[arg(long, value_enum)]
    feature_profile: Vec<FeatureProfile>,
    /// Repeat to combine dev and release builds (default: dev)
    #[arg(long, value_enum)]
    build_profile: Vec<BuildProfile>,
    /// Run Cargo check offline
    #[arg(long)]
    offline: bool,
    /// Add a workspace library to the external API roots
    #[arg(long)]
    open_package: Vec<String>,
    /// Print all findings and their callers as JSON
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
enum FeatureProfile {
    Default,
    All,
    NoDefault,
}

impl FeatureProfile {
    fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::All => "all",
            Self::NoDefault => "no-default",
        }
    }

    fn cargo_flag(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::All => Some("--all-features"),
            Self::NoDefault => Some("--no-default-features"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
enum BuildProfile {
    Dev,
    Release,
}

impl BuildProfile {
    fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }
}

fn run(args: Args) -> Result<()> {
    let report = audit::audit(&args)?;
    let mut stdout = io::stdout().lock();
    if args.json {
        serde_json::to_writer_pretty(&mut stdout, &report)?;
        writeln!(stdout)?;
    } else {
        report.write_text(&mut stdout)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run(Args::parse()) {
        eprintln!("dejasu: {error:#}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
