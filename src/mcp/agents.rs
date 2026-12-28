use std::{
    env,
    path::{Path, PathBuf},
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
}
