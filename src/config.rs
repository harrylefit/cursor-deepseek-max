use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "cursor-deepseek", about = "DeepSeek proxy for Cursor IDE")]
pub struct Cli {
    #[arg(short, long, default_value = "9000")]
    pub port: u16,

    #[arg(long, default_value = "https://api.deepseek.com")]
    pub endpoint: String,

    #[arg(short, long, default_value_t = false)]
    pub verbose: bool,

    #[arg(long, default_value_t = false)]
    pub no_thinking: bool,
}
