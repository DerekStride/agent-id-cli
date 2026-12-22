pub mod activity;
pub mod cli;
pub mod herdr;
pub mod names;
pub mod prime;
pub mod registry;
pub mod rex;

use anyhow::Result;

pub fn run(cli: cli::Cli) -> Result<()> {
    if matches!(cli.backend, cli::Backend::Http) {
        anyhow::bail!("HTTP backend not implemented");
    }
    match cli.command {
        cli::Commands::Register(args) => registry::execute_register(&args, cli.backend),
        cli::Commands::Lookup(args) => registry::execute_lookup(&args, cli.backend),
        cli::Commands::Current(args) => registry::execute_current(&args, cli.backend),
        cli::Commands::Annotate(args) => registry::execute_annotate(&args, cli.backend),
        cli::Commands::Discover(args) => registry::execute_discover(&args, cli.backend),
        cli::Commands::Prune(args) => registry::execute_prune(&args, cli.backend),
        cli::Commands::Prime(args) => prime::execute(&args),
    }
}
