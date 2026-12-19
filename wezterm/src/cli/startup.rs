use clap::Parser;
use wezterm_client::client::Client;

/// The exit status of a `startup` whose multiplexer has no start-up of its
/// own.
pub const NO_STARTUP: i32 = 3;

#[derive(Debug, Parser, Clone)]
pub struct Startup {}

impl Startup {
    pub async fn run(&self, client: Client) -> anyhow::Result<()> {
        let answer = client.get_startup(codec::GetStartup {}).await?;
        let Some(startup) = answer.startup else {
            eprintln!(
                "the multiplexer has no start-up of its own: only a multiplexer server does"
            );
            std::process::exit(NO_STARTUP);
        };
        println!("{}", serde_json::to_string(&startup)?);
        Ok(())
    }
}
