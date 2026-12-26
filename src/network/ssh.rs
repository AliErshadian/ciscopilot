
use anyhow::{anyhow, Context, Result};
use ssh2::{MethodType, Session};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::config::devices::Device;

// --------------------------------------------------
// SSH ALGORITHM CONFIGURATION
// --------------------------------------------------

fn set_ssh_preferences(session: &Session) -> Result<()> {
    println!("[SSH] Configuring KEX...");

    match session.method_pref(
        MethodType::Kex,
        "diffie-hellman-group14-sha1",
    ) {
        Ok(_) => {
            println!("[SSH] KEX configured successfully");
        }
        Err(error) => {
            eprintln!("[SSH ERROR] KEX configuration failed");
            eprintln!("[SSH ERROR] Details: {:#}", error);
            return Err(error).context("KEX configuration failed");
        }
    }

    Ok(())
}

// --------------------------------------------------
// ROUTER PROMPT DETECTION
// --------------------------------------------------

fn is_router_prompt(data: &[u8]) -> bool {

    let text = String::from_utf8_lossy(data);

    let last_line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();

    last_line.ends_with('#') || last_line.ends_with('>')
}

// --------------------------------------------------
// READ OUTPUT UNTIL PROMPT
// --------------------------------------------------

fn read_until_prompt(
    channel: &mut ssh2::Channel,
) -> Result<String> {

    let mut output = Vec::new();
    let mut buffer = [0u8; 4096];

    loop {

        match channel.read(&mut buffer) {

            Ok(0) => {
                return Err(anyhow!("SSH channel closed"));
            }

            Ok(size) => {

                output.extend_from_slice(&buffer[..size]);

                if is_router_prompt(&output) {
                    break;
                }

                if output.len() > 10 * 1024 * 1024 {
                    return Err(anyhow!("Output exceeded 10 MB"));
                }
            }

            Err(error)
                if error.kind() == std::io::ErrorKind::Interrupted =>
            {
                continue;
            }

            Err(error) => {
                return Err(error).context("Failed reading SSH output");
            }
        }
    }

    Ok(String::from_utf8_lossy(&output).to_string())
}

// --------------------------------------------------
// SEND COMMAND
// --------------------------------------------------

fn send_command(
    channel: &mut ssh2::Channel,
    command: &str,
) -> Result<String> {

    channel.write_all(command.as_bytes())
        .context("Failed to send command")?;

    channel.write_all(b"\n")
        .context("Failed to send newline")?;

    channel.flush()
        .context("Failed to flush command")?;

    read_until_prompt(channel)
        .with_context(|| format!("Failed to read output for: {}", command))
}

// --------------------------------------------------
// CONNECT AND EXECUTE
// --------------------------------------------------

pub fn connect_and_execute(
    device: &Device,
    commands: &[String],
) -> Result<String> {

    println!("\n========================================");
    println!("[DEVICE] {}", device.name);
    println!("[DEVICE] {}", device.host);
    println!("========================================");

    // TCP CONNECTION

    let address = format!("{}:{}", device.host, device.port);

    println!("[TCP] Connecting to {}...", address);

    let tcp = TcpStream::connect_timeout(
        &address.parse()?,
        Duration::from_secs(10),
    ).context("TCP connection failed")?;

    tcp.set_read_timeout(Some(Duration::from_secs(60)))?;

    tcp.set_write_timeout(Some(Duration::from_secs(30)))?;

    println!("[TCP] Connection established.");

    // SSH SESSION

    println!("[SSH] Creating session...");

    let mut session = Session::new()
        .context("Failed to create SSH session")?;

    session.set_tcp_stream(tcp);

    session.set_timeout(60000);

    // SSH ALGORITHMS

    set_ssh_preferences(&session)?;

    // SSH HANDSHAKE

    println!("[SSH] Starting handshake...");

    session.handshake()
        .context("SSH handshake failed")?;

    println!("[SSH] Handshake successful.");

    // AUTHENTICATION

    println!("[AUTH] Authenticating user {}...", device.username);

    session.userauth_password(
        &device.username,
        &device.password,
    ).context("SSH password authentication failed")?;

    if !session.authenticated() {
        return Err(anyhow!("Authentication failed"));
    }

    println!("[AUTH] Authentication successful.");

    // OPEN SSH CHANNEL

    println!("[CHANNEL] Opening SSH channel...");

    let mut channel = session.channel_session()
        .context("Failed to open SSH channel")?;

    channel.request_pty(
        "vt100",
        None,
        Some((512, 24, 0, 0)),
    ).context("Failed to request PTY")?;

    channel.shell()
        .context("Failed to start interactive shell")?;

    println!("[CHANNEL] Interactive shell started.");

    // INITIAL PROMPT

    println!("[ROUTER] Waiting for initial prompt...");

    let initial_prompt = read_until_prompt(&mut channel)?;

    println!("[ROUTER] Prompt detected.");

    // REPORT

    let mut report = String::new();

    report.push_str(&format!("Device: {}\n", device.name));
    report.push_str(&format!("IP Address: {}\n", device.host));
    report.push_str(&format!("Device Type: {}\n", device.device_type));

    report.push_str("\nInitial Prompt:\n");
    report.push_str(initial_prompt.trim());
    report.push('\n');

    // DISABLE PAGINATION

    println!("[ROUTER] Disabling pagination...");

    send_command(
        &mut channel,
        "terminal length 0",
    )?;

    send_command(
        &mut channel,
        "terminal width 512",
    )?;

    // EXECUTE COMMANDS

    for command in commands {

        println!("[COMMAND] Executing: {}", command);

        report.push_str("\n");
        report.push_str(&format!("$ {}\n", command));
        report.push_str(&"-".repeat(70));
        report.push('\n');

        let output = send_command(
            &mut channel,
            command,
        )?;

        report.push_str(&output);
        report.push('\n');

        println!("[COMMAND] Completed: {}", command);
    }

    // CLOSE CHANNEL

    println!("[SSH] Closing channel...");

    channel.close()
        .context("Failed to close SSH channel")?;

    println!("[SSH] Session completed successfully.");

    Ok(report)
}
