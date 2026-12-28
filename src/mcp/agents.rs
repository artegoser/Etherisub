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
    Claude(PathBuf),
    Cursor(PathBuf),
}

impl Agent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Codex(_) => "Codex",
            Self::Claude(_) => "Claude Code",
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
            found.push(Self::Claude(binary));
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

impl Agent {
    pub fn register(&self) -> Result<()> {
        self.install(
            executable()?
                .to_str()
                .context("Unsupported executable path")?,
        )
    }

    fn install(&self, command: &str) -> Result<()> {
        let path = match self {
            Self::Claude(binary) => {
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
                return Ok(());
            }
            Self::Cursor(path) | Self::Codex(path) => path,
        };
        let dir = path.parent().context("Missing settings directory")?;
        fs::create_dir_all(dir)?;
        ensure!(!path.is_symlink(), "Edit the linked settings file manually");
        let existing = match fs::read_to_string(path) {
            Ok(data) => Some(data),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let conflict =
            "An etherisub server already exists. Check its command in the agent settings.";
        let updated = if matches!(self, Self::Codex(_)) {
            let mut config = existing
                .as_deref()
                .unwrap_or("")
                .parse::<DocumentMut>()
                .map_err(|_| anyhow::anyhow!("Check the syntax of config.toml"))?;
            let servers = config
                .entry("mcp_servers")
                .or_insert_with(|| Table::new().into())
                .as_table_mut()
                .context("Expected an mcp_servers table")?;
            ensure!(!servers.contains_key("etherisub"), "{conflict}");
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
            servers["etherisub"] = server.into();
            config.to_string()
        } else {
            let mut config: Value = serde_json::from_str(existing.as_deref().unwrap_or("{}"))
                .context("Check the syntax of mcp.json")?;
            let servers = config
                .as_object_mut()
                .context("Expected a JSON object")?
                .entry("mcpServers")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .context("Expected an mcpServers object")?;
            ensure!(!servers.contains_key("etherisub"), "{conflict}");
            servers.insert(
                "etherisub".into(),
                json!({"command":command,"args":["mcp"]}),
            );
            serde_json::to_string_pretty(&config)? + "\n"
        };
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(updated.as_bytes())?;
        if let Some(before) = existing {
            ensure!(
                fs::read_to_string(path)? == before,
                "Settings changed. Try again."
            );
            file.persist(path)?;
        } else {
            file.persist_noclobber(path)?;
        }
        Ok(())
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
        agent.install("/test path/editor")?;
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
        assert!(agent.install("different").is_err());
        assert_eq!(fs::read_to_string(path)?, data);
        Ok(())
    }

    #[test]
    fn cursor_preserves_other_servers_and_rejects_bad_json() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mcp.json");
        let agent = Agent::Cursor(path.clone());
        fs::write(&path, "broken")?;
        assert!(agent.install("test").is_err());
        assert_eq!(fs::read_to_string(&path)?, "broken");
        fs::write(
            &path,
            r#"{"mcpServers":{"other":{"command":"a"}},"other":true}"#,
        )?;
        agent.install("/test path/editor")?;
        let data = fs::read_to_string(&path)?;
        let config: Value = serde_json::from_str(&data)?;
        assert_eq!(config["other"], true);
        assert_eq!(config["mcpServers"]["other"]["command"], "a");
        assert_eq!(
            config["mcpServers"]["etherisub"],
            json!({"command":"/test path/editor","args":["mcp"]})
        );
        assert!(agent.install("different").is_err());
        assert_eq!(fs::read_to_string(path)?, data);
        Ok(())
    }
}
