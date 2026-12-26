
use anyhow::{Context, Result};
use serde::Deserialize;
use std::fs;

#[derive(Debug, Deserialize, Clone)]
pub struct Command {
    pub name: String,
    pub command: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct CommandConfig {
    pub commands: Vec<Command>,
}

pub fn load_commands(path: &str) -> Result<Vec<Command>> {
    let content = fs::read_to_string(path)
        .context("Failed to read commands.json")?;

    let config: CommandConfig = serde_json::from_str(&content)
        .context("Invalid commands.json format")?;

    let commands: Vec<Command> = config
        .commands
        .into_iter()
        .filter(|command| command.enabled)
        .collect();

    Ok(commands)
}
