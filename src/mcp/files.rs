use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

use anyhow::Result;
use tempfile::{Builder, TempDir, TempPath};

const LIMIT: usize = 32;
pub(super) const LIFETIME: Duration = Duration::from_secs(15 * 60);

enum Event {
    Keep(u32, TempPath),
    Disconnect(u32),
}

pub(super) struct Files {
    pub(super) jobs: super::jobs::Jobs,
    directory: PathBuf,
    events: mpsc::Sender<Event>,
}

impl Files {
    // The editor owns the directory so revoking access also removes pending renders.
    pub fn start() -> Result<(TempDir, Self)> {
        let mut builder = Builder::new();
        builder.prefix("etherisub-mcp-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir()?;
        let files = Self::in_directory(std::path::absolute(dir.path())?, LIFETIME)?;
        Ok((dir, files))
    }

    fn in_directory(directory: PathBuf, lifetime: Duration) -> Result<Self> {
        let (events, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("mcp-files".into())
            .spawn(move || {
                let mut queue: VecDeque<(Instant, u32, TempPath)> = VecDeque::new();
                loop {
                    let now = Instant::now();
                    while queue.front().is_some_and(|entry| entry.0 <= now) {
                        queue.pop_front();
                    }
                    let wait = queue.front().map_or(lifetime, |entry| entry.0 - now);
                    match receiver.recv_timeout(wait) {
                        Ok(Event::Keep(client, file)) => {
                            queue.push_back((Instant::now() + lifetime, client, file));
                            if queue.len() > LIMIT {
                                queue.pop_front();
                            }
                        }
                        Ok(Event::Disconnect(client)) => queue.retain(|entry| entry.1 != client),
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => (),
                    }
                }
            })?;
        Ok(Self {
            directory,
            events,
            jobs: Default::default(),
        })
    }

    pub fn create(&self, suffix: &str) -> Result<TempPath> {
        Ok(Builder::new()
            .prefix("clip-")
            .suffix(suffix)
            .tempfile_in(&self.directory)?
            .into_temp_path())
    }

    pub fn keep(&self, client: u32, file: TempPath) -> Result<()> {
        self.keeper(client)(file)
    }

    pub fn keeper(
        &self,
        client: u32,
    ) -> impl FnOnce(TempPath) -> Result<()> + Send + 'static + use<> {
        let events = self.events.clone();
        move |file| {
            events
                .send(Event::Keep(client, file))
                .map_err(|_| anyhow::anyhow!("File storage closed"))
        }
    }

    pub fn disconnect(&self, client: u32) {
        self.jobs.disconnect(client);
        let _ = self.events.send(Event::Disconnect(client));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wait_removed(path: &std::path::Path) {
        for _ in 0..200 {
            if !path.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Not removed: {path:?}");
    }

    #[test]
    fn idle_expiry_runs_without_another_request() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let files = Files::in_directory(dir.path().into(), Duration::from_millis(250))?;
        let file = files.create(".mp4")?;
        let path = file.to_path_buf();
        files.keep(1, file)?;
        assert!(path.exists());
        wait_removed(&path);
        Ok(())
    }

    #[test]
    fn eviction_client_and_session_cleanup() -> Result<()> {
        let (session, files) = Files::start()?;
        let mut paths = Vec::new();
        for index in 0..=LIMIT {
            let file = files.create(".png")?;
            paths.push(file.to_path_buf());
            files.keep((index % 2) as u32, file)?;
        }
        wait_removed(&paths[0]);
        assert!(paths[1..].iter().all(|p| p.exists()));
        files.disconnect(1);
        wait_removed(&paths[LIMIT - 1]);
        assert!(paths[LIMIT].exists());
        drop(session);
        assert!(paths.iter().all(|p| !p.exists()));
        Ok(())
    }
}
