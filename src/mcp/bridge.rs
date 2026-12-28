use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant, SystemTime},
};

use super::files::Files;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn timeout(name: &str) -> Duration {
    Duration::from_secs(if matches!(name, "sync_subtitles" | "screenshot") {
        300
    } else {
        25
    })
}

pub(super) struct Client;

impl Drop for Client {
    fn drop(&mut self) {
        let _ = call("disconnect", Value::Null);
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Endpoint {
    port: u16,
    token: [u8; 32],
}

fn path() -> Result<PathBuf> {
    Ok(crate::ui::config_dir()
        .context("No configuration directory")?
        .join("etherisub/mcp.json"))
}

pub(super) fn line(input: &mut impl BufRead, limit: u64) -> Result<Option<Vec<u8>>> {
    let mut buffer = Vec::new();
    let len = input.take(limit + 1).read_until(b'\n', &mut buffer)?;
    ensure!(len as u64 <= limit, "Message too large");
    Ok((len != 0).then_some(buffer))
}

pub(super) fn call(name: &str, args: Value) -> Result<Value> {
    let endpoint: Endpoint = serde_json::from_slice(
        &fs::read(path()?).context("Open Etherisub and enable MCP in Settings")?,
    )?;
    let socket = send(&endpoint, name, args, timeout(name))?;
    let limit = if matches!(name, "video_frame" | "screenshot") {
        64
    } else {
        16
    };
    let bytes =
        line(&mut BufReader::new(socket), limit * 1024 * 1024)?.context("Editor disconnected")?;
    Ok(serde_json::from_slice(&bytes)?)
}

// The editor serializes calls. Include time spent waiting for a previous
// client in the listener backlog, before the editor can accept this socket.
fn send(endpoint: &Endpoint, name: &str, args: Value, wait: Duration) -> Result<TcpStream> {
    let expires = SystemTime::now() + wait;
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port))
        .context("Enable MCP in the open editor")?;
    socket.set_read_timeout(Some(wait + Duration::from_secs(5)))?;
    socket.write_all(&endpoint.token)?;
    serde_json::to_writer(&socket, &(std::process::id(), name, args, expires))?;
    writeln!(socket)?;
    Ok(socket)
}

pub struct Request {
    pub name: String,
    pub deadline: Instant,
    pub args: Value,
    pub reply: mpsc::Sender<Result<super::Reply>>,
}

pub struct Access {
    _directory: tempfile::TempDir,
    endpoint: Endpoint,
    sender: async_channel::Sender<Request>,
}

impl Access {
    pub fn start() -> Result<(Self, async_channel::Receiver<Request>)> {
        let (directory, files) = Files::start()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("{e}"))?;
        let endpoint = Endpoint { port, token };
        let path = path()?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&file, &endpoint)?;
        file.persist(path)?;
        let (sender, receiver) = async_channel::bounded(1);
        let access = Self {
            _directory: directory,
            endpoint,
            sender: sender.clone(),
        };
        std::thread::Builder::new()
            .name("mcp".into())
            .spawn(move || {
                for socket in listener.incoming().flatten() {
                    if sender.is_closed() {
                        break;
                    }
                    let _ = handle(socket, &token, &sender, &files);
                }
            })?;
        Ok((access, receiver))
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        self.sender.close();
        // Wake accept even when no agent is connected.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.endpoint.port));
        if let Ok(path) = path()
            && let Ok(data) = fs::read(&path)
            && serde_json::from_slice::<Endpoint>(&data).ok().as_ref() == Some(&self.endpoint)
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn handle(
    mut socket: TcpStream,
    token: &[u8; 32],
    sender: &async_channel::Sender<Request>,
    files: &Files,
) -> Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut provided = [0; 32];
    socket.read_exact(&mut provided)?;
    ensure!(provided == *token, "Access denied");
    let bytes = line(&mut BufReader::new(&socket), 1024 * 1024)?.context("Missing tool call")?;
    let (client, name, args, expires): (u32, String, Value, SystemTime) =
        serde_json::from_slice(&bytes)?;
    if name == "disconnect" {
        files.disconnect(client);
        writeln!(socket, "null")?;
        return Ok(());
    }
    let now = Instant::now();
    let wait = expires
        .duration_since(SystemTime::now())
        .unwrap_or_default()
        .min(timeout(&name));
    if wait.is_zero() {
        serde_json::to_writer(
            &socket,
            &super::failure("Request expired before dispatch".into()),
        )?;
        writeln!(socket)?;
        return Ok(());
    }
    let deadline = now + wait;
    let (reply, result) = mpsc::channel();
    sender
        .send_blocking(Request {
            name,
            args,
            reply,
            deadline,
        })
        .context("Access disabled")?;
    let value = result
        .recv_timeout(wait)?
        .and_then(|reply| reply.content(files, client))
        .unwrap_or_else(|e| super::failure(format!("{e:#}")));
    ensure!(!sender.is_closed(), "Access disabled");
    serde_json::to_writer(&socket, &value)?;
    writeln!(socket)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io;

    #[test]
    fn edit_expiring_behind_another_clients_preview_is_never_dispatched() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let endpoint = Endpoint {
            port: listener.local_addr()?.port(),
            token: [7; 32],
        };
        let (_dir, files) = Files::start()?;
        let (sender, receiver) = async_channel::bounded(1);
        let token = endpoint.token;
        let worker = std::thread::spawn(move || -> Result<()> {
            for _ in 0..2 {
                handle(listener.accept()?.0, &token, &sender, &files)?;
            }
            Ok(())
        });
        let preview = send(
            &endpoint,
            "sync_subtitles",
            json!({"revision":"r"}),
            Duration::from_secs(5),
        )?;
        let request = receiver.recv_blocking()?;
        assert_eq!(request.name, "sync_subtitles");
        let mut edit = send(
            &endpoint,
            "edit_subtitles",
            json!({"revision":"r","operations":[{"op":"add","start":1,"end":2,"text":"Late"}]}),
            Duration::from_millis(20),
        )?;
        edit.set_read_timeout(Some(Duration::from_millis(50)))?;
        let error = edit.read(&mut [0]).unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
        edit.set_read_timeout(Some(Duration::from_secs(5)))?;
        request
            .reply
            .send(Ok(super::super::Reply::Text(json!({"applied":false}))))
            .unwrap();
        assert!(line(&mut BufReader::new(preview), 1024)?.is_some());
        // The channel closes when the worker has handled both sockets. Any
        // second message here would be an edit with a still-valid revision.
        assert!(receiver.recv_blocking().is_err());
        worker.join().unwrap()?;
        let reply: Value = serde_json::from_slice(
            &line(&mut BufReader::new(edit), 1024)?.context("Missing expiry reply")?,
        )?;
        assert_eq!(reply["isError"], true);
        assert!(
            reply["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("expired")
        );
        Ok(())
    }
}
