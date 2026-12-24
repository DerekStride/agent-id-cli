pub mod activity;
pub mod cli;
mod config;
pub mod herdr;
pub mod names;
pub mod prime;
pub mod registry;
pub mod rex;

use anyhow::Result;

pub fn run(cli: cli::Cli) -> Result<()> {
    let (backend, path) = config::resolve(cli.backend, cli.sqlite_path)?;
    if matches!(backend, cli::Backend::Http) {
        anyhow::bail!("HTTP backend not implemented");
    }
    let registry = || registry::Registry::configured(backend, path);
    match cli.command {
        cli::Commands::Register(args) => registry::execute_register(&args, &registry()?),
        cli::Commands::Lookup(args) => registry::execute_lookup(&args, &registry()?),
        cli::Commands::Current(args) => registry::execute_current(&args, &registry()?),
        cli::Commands::Annotate(args) => registry::execute_annotate(&args, &registry()?),
        cli::Commands::Discover(args) => registry::execute_discover(&args, &registry()?),
        cli::Commands::Prune(args) => registry::execute_prune(&args, &registry()?),
        cli::Commands::Prime(args) => prime::execute(&args),
    }
}
