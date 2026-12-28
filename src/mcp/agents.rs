use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Table, value};

use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Agent {
    Codex(PathBuf),
    Claude { binary: PathBuf, config: PathBuf },
    Cursor(PathBuf),
}

impl Agent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Codex(_) => "Codex",
            Self::Claude { .. } => "Claude Code",
            Self::Cursor(_) => "Cursor",
        }
    }

    pub fn installed() -> Vec<Self> {
        let Some(home) = env::home_dir() else {
            return vec![];
        };
        let mut dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|path| path.is_absolute())
            .collect();
        dirs.extend([home.join(".local/bin"), home.join(".bun/bin")]);
        #[cfg(unix)]
        dirs.extend([
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
        ]);
        Self::detect(&home, env::var_os("CODEX_HOME").map(PathBuf::from), &dirs)
    }

    fn detect(home: &Path, codex_home: Option<PathBuf>, dirs: &[PathBuf]) -> Vec<Self> {
        let find = |name: &str| {
            dirs.iter()
                .map(|dir| dir.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
                .find(|path| path.is_file())
        };
        let mut found = Vec::new();
        let codex = codex_home.unwrap_or_else(|| home.join(".codex"));
        if codex.join("config.toml").is_file() || find("codex").is_some() {
            found.push(Self::Codex(codex.join("config.toml")));
        }
        if let Some(binary) = find("claude") {
            let config = env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.to_owned())
                .join(".claude.json");
            found.push(Self::Claude { binary, config });
        }
        let cursor = home.join(".cursor");
        if cursor.is_dir() || find("cursor").is_some() {
            found.push(Self::Cursor(cursor.join("mcp.json")));
        }
        found
    }
}

fn executable() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(appimage) = env::var_os("APPIMAGE") {
        return Ok(appimage.into());
    }
    let path = env::current_exe()?;
    // The portable Linux archive starts through its bundled dynamic loader.
    if path.ends_with("lib/loader") {
        return Ok(path.parent().unwrap().parent().unwrap().join("etherisub"));
    }
    Ok(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registration {
    Add,
    Update(String),
    Current,
    Unavailable,
}

fn command_path() -> Result<String> {
    executable()?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Unsupported executable path"))
}

impl Agent {
    pub fn registration(&self) -> Registration {
        command_path()
            .and_then(|command| self.configure(&command, None))
            .unwrap_or(Registration::Unavailable)
    }

    pub fn register(&self, expected: &Registration) -> Result<()> {
        self.configure(&command_path()?, Some(expected))?;
        Ok(())
    }

    fn configure(&self, command: &str, expected: Option<&Registration>) -> Result<Registration> {
        let path = match self {
            Self::Claude { config, .. } => config,
            Self::Cursor(path) | Self::Codex(path) => path,
        };
        ensure!(!path.is_symlink(), "Edit the linked settings file manually");
        let existing = match fs::read_to_string(path) {
            Ok(data) => Some(data),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let config = Config::parse(self, existing.as_deref())?;
        let state = match config.command()? {
            None => Registration::Add,
            Some(old) if old == command => Registration::Current,
            Some(old) => Registration::Update(old.to_owned()),
        };
        let Some(expected) = expected else {
            return Ok(state);
        };
        ensure!(
            *expected == state,
            "Settings changed. Check the new status and try again."
        );
        ensure!(state != Registration::Current, "Already up to date.");

        if state == Registration::Add
            && let Self::Claude { binary, .. } = self
        {
            let mut cli = Command::new(binary);
            cli.args([
                "mcp",
                "add",
                "--scope",
                "user",
                "etherisub",
                "--",
                command,
                "mcp",
            ]);
            if let Some(home) = env::home_dir() {
                cli.current_dir(home);
            }
            let output = cli.output().context("Could not run Claude Code")?;
            ensure!(
                output.status.success(),
                "Claude Code declined the change. Check for an existing etherisub server."
            );
            return Ok(Registration::Current);
        }

        let updated = config.set_command(command, state == Registration::Add)?;
        let dir = path.parent().context("Missing settings directory")?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(updated.as_bytes())?;
        if let Some(before) = existing {
            ensure!(
                !path.is_symlink() && fs::read_to_string(path)? == before,
                "Settings changed. Try again."
            );
            file.persist(path)?;
        } else {
            file.persist_noclobber(path)?;
        }
        Ok(Registration::Current)
    }
}

enum Config {
    Codex(DocumentMut),
    Json(Value),
}

impl Config {
    fn parse(agent: &Agent, existing: Option<&str>) -> Result<Self> {
        if matches!(agent, Agent::Codex(_)) {
            let config = existing
                .unwrap_or("")
                .parse::<DocumentMut>()
                .map_err(|_| anyhow::anyhow!("Check the syntax of config.toml"))?;
            Ok(Self::Codex(config))
        } else {
            let config = serde_json::from_str(existing.unwrap_or("{}"))
                .map_err(|_| anyhow::anyhow!("Check the agent’s JSON settings."))?;
            Ok(Self::Json(config))
        }
    }

    fn command(&self) -> Result<Option<&str>> {
        let conflict = "Check the custom etherisub entry in the agent settings.";
        let command = match self {
            Self::Codex(config) => {
                let Some(servers) = config.get("mcp_servers") else {
                    return Ok(None);
                };
                let servers = servers
                    .as_table_like()
                    .context("Expected an mcp_servers table")?;
                let Some(server) = servers.get("etherisub") else {
                    return Ok(None);
                };
                let server = server.as_table_like().context(conflict)?;
                let args = server
                    .get("args")
                    .and_then(|a| a.as_array())
                    .context(conflict)?;
                ensure!(
                    !server.contains_key("url")
                        && args.len() == 1
                        && args.get(0).and_then(|v| v.as_str()) == Some("mcp"),
                    conflict
                );
                server.get("command").and_then(|c| c.as_str())
            }
            Self::Json(config) => {
                let Some(servers) = config
                    .as_object()
                    .context("Expected a JSON object")?
                    .get("mcpServers")
                else {
                    return Ok(None);
                };
                let servers = servers
                    .as_object()
                    .context("Expected an mcpServers object")?;
                let Some(server) = servers.get("etherisub") else {
                    return Ok(None);
                };
                ensure!(
                    server.get("url").is_none()
                        && server.get("type").is_none_or(|t| t == "stdio")
                        && server["args"] == json!(["mcp"]),
                    conflict
                );
                server["command"].as_str()
            }
        };
        Ok(Some(command.filter(|s| !s.is_empty()).context(conflict)?))
    }

    fn set_command(mut self, command: &str, add: bool) -> Result<String> {
        match &mut self {
            Self::Codex(config) => {
                if add {
                    let servers = config
                        .entry("mcp_servers")
                        .or_insert_with(|| Table::new().into())
                        .as_table_like_mut()
                        .context("Expected an mcp_servers table")?;
                    let mut server = Table::new();
                    server["command"] = value(command);
                    server["args"] = value(Array::from_iter(["mcp"]));
                    // Codex filters the environment when starting stdio servers.
                    #[cfg(all(unix, not(target_os = "macos")))]
                    if let Some(root) = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
                        && root.is_absolute()
                    {
                        let mut vars = toml_edit::InlineTable::new();
                        vars.insert(
                            "XDG_CONFIG_HOME",
                            root.to_str().context("Unsupported XDG_CONFIG_HOME")?.into(),
                        );
                        server["env"] = value(vars);
                    }
                    servers.insert("etherisub", server.into());
                } else {
                    let field = config["mcp_servers"]["etherisub"]["command"]
                        .as_value_mut()
                        .context("Expected a command")?;
                    let decor = field.decor().clone();
                    *field = command.into();
                    *field.decor_mut() = decor;
                }
                Ok(config.to_string())
            }
            Self::Json(config) => {
                if add {
                    config["mcpServers"]["etherisub"] = json!({"command":command,"args":["mcp"]});
                } else {
                    config["mcpServers"]["etherisub"]["command"] = command.into();
                }
                Ok(serde_json::to_string_pretty(config)? + "\n")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_only_installed_agents() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let dirs = [home.to_owned()];
        assert!(Agent::detect(home, None, &dirs).is_empty());
        fs::create_dir(home.join(".cursor")).unwrap();
        fs::write(home.join(format!("claude{}", env::consts::EXE_SUFFIX)), []).unwrap();
        let custom = home.join("custom");
        fs::create_dir(&custom).unwrap();
        fs::write(custom.join("config.toml"), []).unwrap();
        let found = Agent::detect(home, Some(custom.clone()), &dirs);
        assert_eq!(
            found.iter().map(Agent::name).collect::<Vec<_>>(),
            ["Codex", "Claude Code", "Cursor"]
        );
        assert_eq!(found[0], Agent::Codex(custom.join("config.toml")));
    }

    #[test]
    fn codex_preserves_tables_and_comments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        fs::write(&path, "# prefs\n[mcp_servers.other]\ncommand='other'\n")?;
        let agent = Agent::Codex(path.clone());
        agent.configure("/test path/editor", Some(&Registration::Add))?;
        let data = fs::read_to_string(&path)?;
        let config = data.parse::<DocumentMut>()?;
        assert!(data.contains("# prefs"));
        assert_eq!(
            config["mcp_servers"]["other"]["command"].as_str(),
            Some("other")
        );
        let server = &config["mcp_servers"]["etherisub"];
        assert_eq!(server["command"].as_str(), Some("/test path/editor"));
        assert_eq!(server["args"][0].as_str(), Some("mcp"));
        assert!(
            agent
                .configure("different", Some(&Registration::Add))
                .is_err()
        );
        assert_eq!(fs::read_to_string(path)?, data);
        Ok(())
    }

    #[test]
    fn codex_updates_only_the_command() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let before = r#"# settings
[mcp_servers.other]
command = "other"
[mcp_servers.etherisub]
command = "/old/build" # local
args = ["mcp"]
enabled = false
env = { XDG_CONFIG_HOME = "/my config" }
"#;
        fs::write(&path, before)?;
        let agent = Agent::Codex(path.clone());
        let new = "/new path/Etherisub.AppImage";
        let status = agent.configure(new, None)?;
        assert_eq!(status, Registration::Update("/old/build".into()));
        assert_eq!(fs::read_to_string(&path)?, before);
        agent.configure(new, Some(&status))?;
        assert_eq!(fs::read_to_string(path)?, before.replace("/old/build", new));
        assert_eq!(agent.configure(new, None)?, Registration::Current);
        Ok(())
    }

    #[test]
    fn json_updates_only_the_user_server() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json");
        for agent in [
            Agent::Claude {
                binary: dir.path().join("absent"),
                config: path.clone(),
            },
            Agent::Cursor(path.clone()),
        ] {
            let mut config = json!({
                "mcpServers": {
                    "other": {"command":"other"},
                    "etherisub": {"type":"stdio","command":"/old","args":["mcp"],"env":{"EXTRA":"1"}}
                },
                "projects": {"/project":{"mcpServers":{"etherisub":{"command":"project"}}}}
            });
            fs::write(&path, config.to_string())?;
            let new = "/new path/Etherisub.AppImage";
            let status = agent.configure(new, None)?;
            assert_eq!(status, Registration::Update("/old".into()));
            agent.configure(new, Some(&status))?;
            config["mcpServers"]["etherisub"]["command"] = new.into();
            assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?, config);
            assert_eq!(agent.configure(new, None)?, Registration::Current);
        }
        Ok(())
    }

    #[test]
    fn stale_click_and_custom_servers_are_never_overwritten() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mcp.json");
        let agent = Agent::Cursor(path.clone());
        assert_eq!(agent.configure("new", None)?, Registration::Add);
        let expected = Registration::Update("old".into());
        for entry in [
            json!({"command":"changed","args":["mcp"]}),
            json!({"command":"old","args":["custom"]}),
            json!({"command":"old","args":["mcp"],"url":"custom"}),
            json!({"type":"http","url":"remote"}),
        ] {
            let before = json!({"mcpServers":{"etherisub":entry}}).to_string();
            fs::write(&path, &before)?;
            assert!(agent.configure("new", Some(&expected)).is_err());
            assert_eq!(fs::read_to_string(&path)?, before);
        }
        Ok(())
    }

    #[test]
    fn cursor_preserves_other_servers_and_rejects_bad_json() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mcp.json");
        let agent = Agent::Cursor(path.clone());
        fs::write(&path, "broken")?;
        assert!(agent.configure("test", Some(&Registration::Add)).is_err());
        assert_eq!(fs::read_to_string(&path)?, "broken");
        fs::write(
            &path,
            r#"{"mcpServers":{"other":{"command":"a"}},"other":true}"#,
        )?;
        agent.configure("/test path/editor", Some(&Registration::Add))?;
        let data = fs::read_to_string(&path)?;
        let config: Value = serde_json::from_str(&data)?;
        assert_eq!(config["other"], true);
        assert_eq!(config["mcpServers"]["other"]["command"], "a");
        assert_eq!(
            config["mcpServers"]["etherisub"],
            json!({"command":"/test path/editor","args":["mcp"]})
        );
        assert!(
            agent
                .configure("different", Some(&Registration::Add))
                .is_err()
        );
        assert_eq!(fs::read_to_string(path)?, data);
        Ok(())
    }
}
