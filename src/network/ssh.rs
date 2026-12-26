use anyhow::{Context, Result, anyhow};
use ssh2::{BlockDirections, Channel, ErrorCode, MethodType, Session};
use std::future::Future;
use std::io::{self, Read, Write};
use std::time::Duration;
use tokio::io::Interest;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

use crate::config::devices::Device;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OUTPUT: usize = 10 * 1024 * 1024;

trait Retryable: Into<anyhow::Error> {
    fn would_block(&self) -> bool;
    fn interrupted(&self) -> bool {
        false
    }
}

impl Retryable for ssh2::Error {
    fn would_block(&self) -> bool {
        // LIBSSH2_ERROR_EAGAIN
        self.code() == ErrorCode::Session(-37)
    }
}

impl Retryable for io::Error {
    fn would_block(&self) -> bool {
        self.kind() == io::ErrorKind::WouldBlock
    }

    fn interrupted(&self) -> bool {
        self.kind() == io::ErrorKind::Interrupted
    }
}

// Field order ensures the channel and session are released before the socket.
struct Connection {
    channel: Option<Channel>,
    session: Session,
    tcp: TcpStream,
}

async fn wait_operation<T, E, F>(tcp: &TcpStream, session: &Session, mut operation: F) -> Result<T>
where
    E: Retryable,
    F: FnMut() -> std::result::Result<T, E>,
{
    let deadline = Instant::now() + OPERATION_TIMEOUT;

    let future = async {
        loop {
            // Try immediately: libssh2 may already have buffered data.
            match operation() {
                Ok(value) => return Ok(value),
                Err(error) if error.interrupted() => continue,
                Err(error) if error.would_block() => {}
                Err(error) => return Err(error.into()),
            }

            let direction = session.block_directions();
            let interest = match direction {
                BlockDirections::Outbound => Interest::WRITABLE,
                _ => Interest::READABLE,
            };

            // Retry through Tokio so that readiness is cleared without losing
            // notifications that arrive between attempts.
            let mut result = None;
            let attempt = tcp.try_io(interest, || match operation() {
                Ok(value) => {
                    result = Some(Ok(value));
                    Ok(())
                }
                Err(error) if error.would_block() => {
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                }
                Err(error) if error.interrupted() => {
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                }
                Err(error) => {
                    result = Some(Err(error.into()));
                    Ok(())
                }
            });

            if let Some(result) = result {
                return result;
            }

            if let Err(error) = attempt {
                if error.kind() != io::ErrorKind::WouldBlock {
                    return Err(error.into());
                }
            }

            let direction = session.block_directions();
            let interest = match direction {
                BlockDirections::Inbound => Interest::READABLE,
                BlockDirections::Outbound => Interest::WRITABLE,
                BlockDirections::Both => Interest::READABLE | Interest::WRITABLE,
                BlockDirections::None => Interest::READABLE | Interest::WRITABLE,
            };

            // A short fallback also covers readiness changes between directions.
            tokio::select! {
                ready = tcp.ready(interest) => {
                    ready?;
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
            tokio::task::yield_now().await;
        }
    };

    timeout_until(deadline, future).await
}

async fn timeout_until<T>(deadline: Instant, future: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout_at(deadline, future)
        .await
        .map_err(|_| anyhow!("SSH operation timed out after 60 seconds"))?
}

fn is_router_prompt(data: &[u8]) -> bool {
    let mut end = data.len();

    // Ignore trailing whitespace, preserving the original prompt detection.
    while end > 0 {
        let line_start = data[..end]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|index| index + 1)
            .unwrap_or(0);

        let line = String::from_utf8_lossy(&data[line_start..end]);
        let line = line.trim();

        if !line.is_empty() {
            return line.ends_with('#') || line.ends_with('>');
        }

        if line_start == 0 {
            break;
        }
        end = line_start - 1;
    }

    false
}

async fn connect(device: &Device) -> Result<TcpStream> {
    let host = device
        .host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(&device.host);

    timeout(CONNECT_TIMEOUT, TcpStream::connect((host, device.port)))
        .await
        .map_err(|_| anyhow!("TCP connection timed out"))?
        .context("TCP connection failed")
}

impl Connection {
    async fn open(device: &Device) -> Result<Self> {
        println!(
            "[TCP] {}: connecting to {}:{}",
            device.name, device.host, device.port
        );

        let tcp = connect(device).await?;
        tcp.set_nodelay(true)?;

        let standard = tcp.into_std()?;
        standard.set_nonblocking(true)?;
        let duplicate = standard.try_clone()?;
        let tcp = TcpStream::from_std(standard)?;

        let mut session = Session::new().context("Failed to create SSH session")?;
        session.set_tcp_stream(duplicate);
        session.set_blocking(false);

        // Preserve compatibility with the existing Cisco IOS devices.
        session
            .method_pref(MethodType::Kex, "diffie-hellman-group14-sha1")
            .context("KEX configuration failed")?;

        wait_operation(&tcp, &session.clone(), || session.handshake())
            .await
            .context("SSH handshake failed")?;

        wait_operation(&tcp, &session, || {
            session.userauth_password(&device.username, &device.password)
        })
        .await
        .context("SSH password authentication failed")?;

        if !session.authenticated() {
            return Err(anyhow!("Authentication failed"));
        }

        let mut channel = wait_operation(&tcp, &session, || session.channel_session())
            .await
            .context("Failed to open SSH channel")?;

        wait_operation(&tcp, &session, || {
            channel.request_pty("vt100", None, Some((512, 24, 0, 0)))
        })
        .await
        .context("Failed to request PTY")?;

        wait_operation(&tcp, &session, || channel.shell())
            .await
            .context("Failed to start interactive shell")?;

        Ok(Self {
            channel: Some(channel),
            session,
            tcp,
        })
    }

    async fn read_until_prompt(&mut self) -> Result<String> {
        let channel = self
            .channel
            .as_mut()
            .ok_or_else(|| anyhow!("SSH channel closed"))?;
        let mut output = Vec::new();
        let mut buffer = [0u8; 8192];

        let future = async {
            loop {
                let size = wait_operation(&self.tcp, &self.session, || channel.read(&mut buffer))
                    .await
                    .context("Failed reading SSH output")?;

                if size == 0 {
                    return Err(anyhow!("SSH channel closed"));
                }

                output.extend_from_slice(&buffer[..size]);

                if output.len() > MAX_OUTPUT {
                    return Err(anyhow!("Output exceeded 10 MB"));
                }

                if is_router_prompt(&output) {
                    break;
                }
            }

            Ok(String::from_utf8_lossy(&output).into_owned())
        };

        timeout(OPERATION_TIMEOUT, future)
            .await
            .map_err(|_| anyhow!("Timed out waiting for router prompt"))?
    }

    async fn send_command(&mut self, command: &str) -> Result<String> {
        let mut data = Vec::with_capacity(command.len() + 1);
        data.extend_from_slice(command.as_bytes());
        data.push(b'\n');

        {
            let channel = self
                .channel
                .as_mut()
                .ok_or_else(|| anyhow!("SSH channel closed"))?;
            let mut written = 0;

            while written < data.len() {
                let size =
                    wait_operation(&self.tcp, &self.session, || channel.write(&data[written..]))
                        .await
                        .context("Failed to send command")?;

                if size == 0 {
                    return Err(anyhow!("Failed to send command: SSH channel closed"));
                }
                written += size;
            }

            wait_operation(&self.tcp, &self.session, || channel.flush())
                .await
                .context("Failed to flush command")?;
        }

        self.read_until_prompt()
            .await
            .with_context(|| format!("Failed to read output for: {}", command))
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(channel) = self.channel.as_mut() {
            wait_operation(&self.tcp, &self.session, || channel.close())
                .await
                .context("Failed to close SSH channel")?;
        }
        Ok(())
    }
}

pub struct CommandOutput {
    pub report: String,
    pub header: String,
    pub outputs: Vec<std::result::Result<String, String>>,
}

/// Execute commands over one nonblocking SSH session.
/// With `continue_on_error`, a failed later command preserves earlier results.
pub async fn execute_commands<F>(
    device: &Device,
    commands: &[String],
    tolerate_later_errors: bool,
    mut on_command: F,
) -> Result<CommandOutput>
where
    F: FnMut(usize, &std::result::Result<String, String>) + Send,
{
    let mut connection = Connection::open(device).await?;
    let initial_prompt = connection.read_until_prompt().await?;

    let mut report = String::new();
    report.push_str(&format!("Device: {}\n", device.name));
    report.push_str(&format!("IP Address: {}\n", device.host));
    report.push_str(&format!("Device Type: {}\n", device.device_type));
    report.push_str("\nInitial Prompt:\n");
    report.push_str(initial_prompt.trim());
    report.push('\n');

    connection.send_command("terminal length 0").await?;
    connection.send_command("terminal width 512").await?;

    let header = report.clone();
    let mut outputs = Vec::with_capacity(commands.len());
    let mut failed = false;

    for (index, command) in commands.iter().enumerate() {
        println!("[COMMAND] {}: {}", device.name, command);

        let result = connection
            .send_command(command)
            .await
            .map_err(|error| format!("{:#}", error));

        match &result {
            Ok(output) => {
                report.push_str(&format!(
                    "\n$ {}\n{}\n{}\n",
                    command,
                    "-".repeat(70),
                    output
                ));
            }
            Err(error) => {
                if !tolerate_later_errors || index == 0 {
                    return Err(anyhow!("{}", error));
                }
                failed = true;
            }
        }

        on_command(index, &result);
        outputs.push(result);

        if failed {
            break;
        }
    }

    if let Err(error) = connection.close().await {
        if !tolerate_later_errors || outputs.is_empty() {
            return Err(error);
        }
        eprintln!("[SSH] {}: {:#}", device.name, error);
    }

    println!("[SSH] {}: session completed", device.name);

    Ok(CommandOutput {
        report,
        header,
        outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_router_prompts() {
        assert!(is_router_prompt(b"output\r\nRouter#"));
        assert!(is_router_prompt(b"Router>\r\n"));
        assert!(!is_router_prompt(b"Router#\r\nmore output"));
        assert!(!is_router_prompt(b""));
    }

    #[tokio::test]
    async fn closes_unresponsive_connection_on_cancellation() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let device = Device {
            name: "test".into(),
            host: "localhost".into(),
            username: "test".into(),
            password: "test".into(),
            port,
            device_type: "cisco_ios".into(),
        };

        let task =
            tokio::spawn(async move { execute_commands(&device, &[], false, |_, _| {}).await });

        let (mut socket, _) = listener.accept().await.unwrap();
        use tokio::io::AsyncReadExt;
        let mut buffer = [0u8; 256];
        let size = timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert!(size > 0);

        task.abort();
        let _ = task.await;

        timeout(Duration::from_secs(5), async {
            loop {
                match socket.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => continue,
                }
            }
        })
        .await
        .expect("cancelled SSH task should close its socket");
    }
}
