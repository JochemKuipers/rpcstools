use anyhow::Result;
use clap::Parser;
use rpcstools::{Cli, run};

fn main() -> Result<()> {
    run(Cli::parse())
}
