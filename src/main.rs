use std::{fs::File, path::PathBuf};

use anyhow::{Context, Result};
use clap::Parser;
use electricity_plan_compare::{compare, load_plans, load_usage};

#[derive(Debug, Parser)]
#[command(about = "Compare electricity plans against NEM12 interval usage data")]
struct Args {
    /// NEM12 CSV usage file
    #[arg(long)]
    usage: PathBuf,

    /// TOML file containing usage settings and electricity plans
    #[arg(long)]
    plans: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let plans_file =
        File::open(&args.plans).with_context(|| format!("opening {}", args.plans.display()))?;
    let config = load_plans(plans_file).context("reading plan configuration")?;
    let usage_file =
        File::open(&args.usage).with_context(|| format!("opening {}", args.usage.display()))?;
    let usage = load_usage(usage_file).context("reading NEM12 usage data")?;
    let results = compare(&usage, &config).context("calculating plan costs")?;

    println!(
        "{:<30} {:>18} {:>20}",
        "Plan", "Observed period (AUD)", "Annualized (AUD)"
    );
    for result in results {
        println!(
            "{:<30} {:>18.2} {:>20.2}",
            result.name, result.period_cost, result.annualized_cost
        );
    }
    println!(
        "\nAnnualized estimates assume the observed usage profile repeats throughout a 365-day year."
    );
    Ok(())
}
