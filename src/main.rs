use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use helsesjekker::config::Config;
use helsesjekker::probe::{DEFAULT_USER_AGENT, HttpProbe};
use helsesjekker::{reporter, runner};

#[tokio::main]
async fn main() -> ExitCode {
    let Some(path) = env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: helsesjekker <config.toml>");
        return ExitCode::from(2);
    };

    let config = match Config::load(&path) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };

    let user_agent = config.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT);
    let probe = match HttpProbe::with_user_agent(config.timeout(), config.slow_after(), user_agent)
    {
        Ok(probe) => probe.with_max_redirects(config.max_redirects),
        Err(err) => {
            eprintln!("could not build HTTP client: {err}");
            return ExitCode::from(2);
        }
    };

    let results = runner::run_checks(&probe, &config.targets, config.concurrency).await;

    match reporter::to_json(&results) {
        Ok(json) => println!("{json}"),
        Err(err) => {
            eprintln!("could not serialize results: {err}");
            return ExitCode::from(2);
        }
    }
    eprintln!("{}", reporter::summary(&results));

    ExitCode::from(reporter::exit_code(&results))
}
