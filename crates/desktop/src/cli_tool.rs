//! The `sumo` command-line tool the desktop app bundles (Tauri's
//! `externalBin`, beside the app's executable), installed the way
//! `install.sh` / `install.ps1` install a released one: `sumo` in
//! `$SIGMA_HOME/bin`, `SIGMA_HOME` and `PATH` set for new shells, and a
//! starter config.xml declaring the SUMO KB, written by `sumo config` itself.
//!
//! On macOS and Linux the installed `sumo` is a link to the bundled one, so it
//! follows the app's updates; Windows gets a copy.
//!
//! Requests are `{ op }`: `status` (where things are and what is installed)
//! and `install` (which reports what it did, step by step).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use sigmakee_rs_sdk::manager::default_config_write_path;

/// The starter KB `install.sh` declares.
const SUMO_KB_FILES: [&str; 4] = [
    "english_format.kif",
    "domainEnglishFormat.kif",
    "Merge.kif",
    "Mid-level-ontology.kif",
];

#[cfg(windows)]
const EXE: &str = "sumo.exe";
#[cfg(not(windows))]
const EXE: &str = "sumo";

pub struct CliTool {
    /// The bundled `sumo`; `None` in a build without it.
    bundled: Option<PathBuf>,
}

impl CliTool {
    pub fn new() -> Self {
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join(EXE)))
            .filter(|p| p.is_file());
        Self { bundled }
    }

    pub fn call(&self, request: &Value) -> Result<Value, String> {
        match request["op"].as_str().unwrap_or_default() {
            "status" => self.status(),
            "install" => self.install(),
            op => Err(format!("unknown cli op {op:?}")),
        }
    }

    fn status(&self) -> Result<Value, String> {
        let home = sigma_home()?;
        let installed = home.join("bin").join(EXE);
        Ok(json!({
            "bundled": self.bundled,
            "home": home,
            "installed": installed.exists().then_some(&installed),
            "config": home.join("KBs").join("config.xml").exists(),
        }))
    }

    fn install(&self) -> Result<Value, String> {
        let bundled = self
            .bundled
            .as_deref()
            .ok_or("this build of the app does not include the sumo command-line tool")?;
        let user_home = sigmakee_rs_sdk::manager::home_dir().ok_or("no home folder")?;
        let log = install(bundled, &sigma_home()?, &user_home)?;
        Ok(json!({ "log": log, "status": self.status()? }))
    }
}

/// Install `bundled` into `home` (`$SIGMA_HOME`) for the user whose home
/// folder is `user_home`; returns what it did, step by step.
fn install(bundled: &Path, home: &Path, user_home: &Path) -> Result<Vec<String>, String> {
    let bin_dir = home.join("bin");
    let mut log = Vec::new();

    fs::create_dir_all(&bin_dir).map_err(|e| format!("{}: {e}", bin_dir.display()))?;
    let sumo = bin_dir.join(EXE);
    place(bundled, &sumo).map_err(|e| format!("{}: {e}", sumo.display()))?;
    log.push(format!("Installed {}", sumo.display()));

    log.extend(set_environment(home, &bin_dir, user_home)?);

    let ran = |args: &[&str]| -> Result<String, String> {
        let out = Command::new(&sumo)
            .args(args)
            .env("SIGMA_HOME", home)
            .output()
            .map_err(|e| format!("could not run {}: {e}", sumo.display()))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(format!(
                "sumo {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    };
    // Named outright: without `--config`, `sumo config` edits whichever
    // config.xml its lookup finds, which is `~/.sigmakee`'s when `home` has
    // none yet.
    let config = home.join("KBs").join("config.xml");
    let config_arg = config.to_string_lossy();
    let home_arg = home.to_string_lossy();
    ran(&["--config", &config_arg, "config", "--base-dir", &home_arg])?;
    if !config.exists() {
        return Err(format!("sumo config did not create {}", config.display()));
    }
    log.push(format!("Wrote {}", config.display()));
    let mut declare = vec![
        "--config",
        &config_arg,
        "config",
        "--kb",
        "SUMO",
        "--declare",
    ];
    for file in SUMO_KB_FILES {
        declare.extend(["-f", file]);
    }
    ran(&declare)?;
    log.push("Declared the SUMO KB in config.xml".to_string());
    log.push(format!("Installed: {}", ran(&["--version"])?));
    Ok(log)
}

/// `$SIGMA_HOME`, else `~/.sigmakee`: the folder config.xml's `KBs` is in.
fn sigma_home() -> Result<PathBuf, String> {
    default_config_write_path()
        .and_then(|config| Some(config.parent()?.parent()?.to_path_buf()))
        .ok_or_else(|| "no home folder to install into".to_string())
}

/// Put `bundled` at `target`, replacing whatever is there.
fn place(bundled: &Path, target: &Path) -> std::io::Result<()> {
    if target.symlink_metadata().is_ok() {
        fs::remove_file(target)?;
    }
    #[cfg(unix)]
    return std::os::unix::fs::symlink(bundled, target);
    #[cfg(not(unix))]
    fs::copy(bundled, target).map(|_| ())
}

/// `install.sh`'s env file, and a line sourcing it in each shell rc file.
#[cfg(not(windows))]
fn set_environment(home: &Path, bin_dir: &Path, user_home: &Path) -> Result<Vec<String>, String> {
    let env_file = home.join("env");
    fs::write(&env_file, env_script(home, bin_dir))
        .map_err(|e| format!("{}: {e}", env_file.display()))?;
    let mut log = vec![format!("Wrote {}", env_file.display())];
    for rc in [".bashrc", ".zshrc", ".profile"] {
        let rc = user_home.join(rc);
        match add_source_line(&rc, &env_file) {
            Ok(true) => log.push(format!("Updated {}", rc.display())),
            Ok(false) => {}
            Err(e) => log.push(format!("Skipped {}: {e}", rc.display())),
        }
    }
    Ok(log)
}

#[cfg(not(windows))]
fn env_script(home: &Path, bin_dir: &Path) -> String {
    let (home, bin) = (home.display(), bin_dir.display());
    format!(
        "# Added by the SigmaKEE app (Settings > Command-line tool). Installing\n\
         # again regenerates this file; it's safe to `source` more than once.\n\
         export SIGMA_HOME=\"{home}\"\n\
         case \":${{PATH}}:\" in\n  \
           *\":{bin}:\"*) ;;\n  \
           *) export PATH=\"{bin}:$PATH\" ;;\n\
         esac\n"
    )
}

/// Append `. "<env_file>"` to `rc` unless it already names `env_file`;
/// true when it was added. Creates `rc` when missing, as `install.sh` does.
#[cfg(not(windows))]
fn add_source_line(rc: &Path, env_file: &Path) -> std::io::Result<bool> {
    let current = match fs::read_to_string(rc) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let env_file = env_file.display().to_string();
    if current.contains(&env_file) {
        return Ok(false);
    }
    let line = format!("\n# Added by the sigmakee-rs installer\n. \"{env_file}\"\n");
    fs::write(rc, current + &line)?;
    Ok(true)
}

/// `SIGMA_HOME` and the user `PATH` in the registry, as `install.ps1` sets them.
#[cfg(windows)]
fn set_environment(home: &Path, bin_dir: &Path, _user_home: &Path) -> Result<Vec<String>, String> {
    let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "''"));
    let script = format!(
        "$sigma = {home}; $bin = {bin}; \
         [Environment]::SetEnvironmentVariable('SIGMA_HOME', $sigma, 'User'); \
         $path = [Environment]::GetEnvironmentVariable('PATH', 'User'); \
         if ($path -notlike \"*$bin*\") {{ \
           $new = if ([string]::IsNullOrEmpty($path)) {{ $bin }} else {{ \"$bin;$path\" }}; \
           [Environment]::SetEnvironmentVariable('PATH', $new, 'User') }}",
        home = quote(home),
        bin = quote(bin_dir),
    );
    let status = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .map_err(|e| format!("could not run powershell: {e}"))?;
    if !status.success() {
        return Err("could not set SIGMA_HOME and PATH".to_string());
    }
    Ok(vec![
        "Set SIGMA_HOME and PATH for your user account".to_string()
    ])
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sigmakee-cli-tool-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_source_line_is_added_once() {
        let dir = scratch("rc");
        let rc = dir.join(".zshrc");
        let env = dir.join("env");
        fs::write(&rc, "alias ll='ls -l'\n").unwrap();
        assert!(add_source_line(&rc, &env).unwrap());
        assert!(!add_source_line(&rc, &env).unwrap());
        let text = fs::read_to_string(&rc).unwrap();
        assert!(text.starts_with("alias ll='ls -l'\n"));
        assert_eq!(text.matches(&env.display().to_string()).count(), 1);
    }

    #[test]
    fn a_missing_rc_file_is_created() {
        let dir = scratch("missing");
        let rc = dir.join(".bashrc");
        assert!(add_source_line(&rc, &dir.join("env")).unwrap());
        assert!(rc.exists());
    }

    #[test]
    fn the_env_script_puts_bin_on_the_path_once() {
        let script = env_script(Path::new("/h/.sigmakee"), Path::new("/h/.sigmakee/bin"));
        assert!(script.contains("export SIGMA_HOME=\"/h/.sigmakee\""));
        assert!(script.contains("*\":/h/.sigmakee/bin:\"*) ;;"));
        assert!(script.contains("export PATH=\"/h/.sigmakee/bin:$PATH\""));
        assert!(script.is_ascii());
    }

    /// The whole install with the staged `sumo` (packages/desktop/sidecar.mjs),
    /// into a scratch home: skipped when nothing is staged.
    #[test]
    fn installing_sets_up_a_scratch_home() {
        let staged = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries"))
            .ok()
            .and_then(|mut d| d.find_map(|e| Some(e.ok()?.path())));
        let Some(bundled) = staged else {
            eprintln!("no staged sumo; run `npm run sidecar --workspace @sigma/desktop`");
            return;
        };
        let user_home = scratch("install");
        let home = user_home.join(".sigmakee");
        fs::write(user_home.join(".zshrc"), "export EDITOR=vi\n").unwrap();

        install(&bundled, &home, &user_home).unwrap();
        let log = install(&bundled, &home, &user_home).unwrap();

        assert_eq!(fs::read_link(home.join("bin/sumo")).unwrap(), bundled);
        let config = fs::read_to_string(home.join("KBs/config.xml")).unwrap();
        assert!(config.contains("Merge.kif"), "{config}");
        assert!(config.contains(&home.display().to_string()), "{config}");
        let env = home.join("env").display().to_string();
        for rc in [".bashrc", ".zshrc", ".profile"] {
            let text = fs::read_to_string(user_home.join(rc)).unwrap();
            assert_eq!(text.matches(&env).count(), 1, "{rc}: {text}");
        }
        assert!(!log.iter().any(|l| l.starts_with("Updated")), "{log:?}");
        assert!(log.last().unwrap().contains("sumo"), "{log:?}");
    }

    #[test]
    fn placing_replaces_an_existing_file_with_a_link() {
        let dir = scratch("place");
        let bundled = dir.join("bundled");
        let target = dir.join("sumo");
        fs::write(&bundled, "new").unwrap();
        fs::write(&target, "old").unwrap();
        place(&bundled, &target).unwrap();
        assert_eq!(fs::read_link(&target).unwrap(), bundled);
        place(&bundled, &target).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    }
}
