//! The `orbit` command on this computer: is it there, which version, and putting the copy that
//! comes with the app in place. Does what `packaging/install/install.sh` and `install.ps1` do,
//! without the internet: same folders, same line in the shell's start file.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Marks the line the installers add to a shell's start file.
pub const MARK: &str = "added by the Orbit installer";

/// The one line that installs or updates `orbit` from the internet, for this kind of computer.
pub fn install_command(os: &str) -> &'static str {
    if os == "windows" {
        "irm https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.ps1 | iex"
    } else {
        "curl -fsSL https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.sh | sh"
    }
}

fn exe(os: &str) -> &'static str {
    if os == "windows" { "orbit.exe" } else { "orbit" }
}

/// Where the installers put `orbit` when it is not there yet: no administrator needed.
pub fn user_bin(os: &str, home: &Path, local_app_data: Option<&Path>) -> PathBuf {
    match (os, local_app_data) {
        ("windows", Some(l)) => l.join("Programs").join("Orbit"),
        ("windows", None) => home.join("AppData").join("Local").join("Programs").join("Orbit"),
        _ => home.join(".local").join("bin"),
    }
}

/// The first `orbit` in these folders.
pub fn find(dirs: impl IntoIterator<Item = PathBuf>, os: &str) -> Option<PathBuf> {
    dirs.into_iter().map(|d| d.join(exe(os))).find(|p| p.is_file())
}

/// `orbit 0.1.1` → `0.1.1`.
pub fn version_in(output: &str) -> Option<String> {
    let v = output.split_whitespace().nth(1)?;
    v.starts_with(|c: char| c.is_ascii_digit()).then(|| v.to_string())
}

/// Whether version `a` comes before `b`, number by number: 0.9.1 before 0.10.0.
pub fn is_older(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split(['-', '+']).next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect()
    };
    parts(a) < parts(b)
}

/// The start file of the person's shell, where a folder is put on PATH.
pub fn shell_file(shell: &str, os: &str, home: &Path) -> PathBuf {
    match shell.rsplit('/').next().unwrap_or("") {
        "zsh" => home.join(".zshrc"),
        "bash" if os == "macos" => home.join(".bash_profile"),
        "bash" => home.join(".bashrc"),
        "fish" => home.join(".config").join("fish").join("config.fish"),
        _ => home.join(".profile"),
    }
}

/// Add `dir` to PATH in `file`, once. True when the line was added.
pub fn add_to_path(file: &Path, dir: &Path) -> Result<bool, String> {
    let old = std::fs::read_to_string(file).unwrap_or_default();
    if old.contains(MARK) {
        return Ok(false);
    }
    let line = if file.extension().is_some_and(|e| e == "fish") {
        format!("fish_add_path \"{}\"  # {MARK}", dir.display())
    } else {
        format!("export PATH=\"{}:$PATH\"  # {MARK}", dir.display())
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(file, format!("{old}\n{line}\n"))
        .map_err(|e| format!("cannot change {}: {e}; add {} to PATH by hand", file.display(), dir.display()))?;
    Ok(true)
}

/// Put `from` at `dir/orbit`, replacing what is there; a running `orbit` keeps its old file.
pub fn put(from: &Path, dir: &Path, os: &str) -> Result<PathBuf, String> {
    let target = dir.join(exe(os));
    let cannot = |e: std::io::Error| format!("cannot write {}: {e}; check that the folder is yours", target.display());
    std::fs::create_dir_all(dir).map_err(cannot)?;
    let new = dir.join(format!(".{}.new", exe(os)));
    std::fs::copy(from, &new).map_err(cannot)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).map_err(cannot)?;
    }
    if os == "windows" && target.exists() {
        // Windows cannot replace a program that runs, but it can move it aside.
        let old = dir.join("orbit.exe.old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old).map_err(cannot)?;
    }
    std::fs::rename(&new, &target).map_err(cannot)?;
    Ok(target)
}

/// The version an `orbit` program says it is, or why it did not answer.
pub async fn version_of(program: &Path) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.arg("--version").kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| format!("{} did not answer in 10 s", program.display()))?
        .map_err(|e| format!("{} does not start: {e}", program.display()))?;
    version_in(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| format!("{} did not say its version", program.display()))
}

/// Put a folder on the user's PATH on Windows (for programs started after this).
pub async fn add_to_windows_path(dir: &Path) -> Result<(), String> {
    let script = format!(
        "$d='{}'; $p=[Environment]::GetEnvironmentVariable('Path','User'); \
         if (-not (($p -split ';') -contains $d)) {{ [Environment]::SetEnvironmentVariable('Path', ((@($p,$d) | ? {{ $_ }}) -join ';'), 'User') }}",
        dir.display().to_string().replace('\'', "''")
    );
    let mut cmd = tokio::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| "PowerShell did not answer in 30 s; add the folder to PATH by hand".to_string())?
        .map_err(|e| format!("cannot start PowerShell: {e}; add the folder to PATH by hand"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("PATH was not changed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Where to look for `orbit`: PATH, then the installers' folders. An app opened from the Finder
/// has a short PATH, so those are looked at even when PATH does not name them.
pub fn search_dirs(
    os: &str,
    home: &Path,
    local_app_data: Option<&Path>,
    path: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    dirs.push(user_bin(os, home, local_app_data));
    if os == "macos" {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    dirs
}

/// Put the `orbit` that comes with the app in place: over the one found, if that folder is the
/// person's, else in [`user_bin`]; then on PATH. Says what was done.
pub async fn install(
    bundled: &Path,
    found: Option<&Path>,
    os: &str,
    home: &Path,
    local_app_data: Option<&Path>,
    shell: &str,
) -> Result<String, String> {
    let writable = |d: &Path| {
        let probe = d.join(".orbit-write-test");
        let ok = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    };
    let dir = match found.and_then(Path::parent) {
        Some(d) if writable(d) => d.to_path_buf(),
        _ => user_bin(os, home, local_app_data),
    };
    let target = put(bundled, &dir, os)?;
    let version = version_of(&target).await?;
    let on_path = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir));
    let newly = if on_path {
        false
    } else if os == "windows" {
        add_to_windows_path(&dir).await?;
        true
    } else {
        add_to_path(&shell_file(shell, os, home), &dir)?
    };
    let open = if newly { "; open a new terminal window to use it" } else { "" };
    Ok(format!("orbit {version} is installed in {}{open}", dir.display()))
}

/// Take the line the installers added out of a shell's start file. True when there was one.
pub fn remove_from_path(file: &Path) -> Result<bool, String> {
    let Ok(old) = std::fs::read_to_string(file) else { return Ok(false) };
    if !old.contains(MARK) {
        return Ok(false);
    }
    let kept: Vec<&str> = old.lines().filter(|l| !l.contains(MARK)).collect();
    let mut new = kept.join("\n");
    // The installers put an empty line before theirs.
    while new.ends_with('\n') {
        new.pop();
    }
    std::fs::write(file, format!("{new}\n"))
        .map_err(|e| format!("cannot change {}: {e}; delete the line marked \"{MARK}\" by hand", file.display()))?;
    Ok(true)
}

/// Remove `orbit` from this computer: the program and what the installers added to PATH.
/// Says what was done.
pub async fn uninstall(program: &Path, os: &str, home: &Path) -> Result<String, String> {
    let dir = program.parent().map(Path::to_path_buf).unwrap_or_default();
    if os == "windows" {
        // Windows cannot delete a program that runs, but it can move it aside; it goes with the folder later.
        let old = dir.join("orbit.exe.old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(program, &old).map_err(|e| {
            format!("cannot remove {}: {e}; close the programs that use it and try again", program.display())
        })?;
        let script = format!(
            "$d='{}'; $p=[Environment]::GetEnvironmentVariable('Path','User'); \
             [Environment]::SetEnvironmentVariable('Path', (($p -split ';') | ? {{ $_ -and $_ -ne $d }}) -join ';', 'User')",
            dir.display().to_string().replace('\'', "''")
        );
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]).kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(30), cmd.output()).await;
    } else {
        std::fs::remove_file(program).map_err(|e| {
            format!(
                "cannot remove {}: {e}; it may need an administrator: sudo rm {}",
                program.display(),
                program.display()
            )
        })?;
        for shell in ["zsh", "bash", "fish", ""] {
            for os in ["macos", "linux"] {
                remove_from_path(&shell_file(shell, os, home))?;
            }
        }
    }
    Ok(format!("orbit was removed from {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_line_comes_out_and_the_rest_stays() {
        let dir = std::env::temp_dir().join(format!("orbit-cli-unpath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rc = dir.join(".zshrc");
        std::fs::write(&rc, "alias ll='ls -l'\n").unwrap();
        add_to_path(&rc, Path::new("/home/me/.local/bin")).unwrap();
        assert!(remove_from_path(&rc).unwrap());
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), "alias ll='ls -l'\n");
        assert!(!remove_from_path(&rc).unwrap());
        assert!(!remove_from_path(&dir.join("none")).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn versions_compare_number_by_number() {
        assert!(is_older("0.9.1", "0.10.0"));
        assert!(is_older("0.1.1", "0.2.0"));
        assert!(!is_older("0.1.1", "0.1.1"));
        assert!(!is_older("1.0.0", "0.9.9"));
        assert_eq!(version_in("orbit 0.1.1\n").as_deref(), Some("0.1.1"));
        assert_eq!(version_in("command not found"), None);
    }

    #[test]
    fn it_goes_where_the_installers_put_it() {
        let home = Path::new("/home/me");
        assert_eq!(user_bin("linux", home, None), Path::new("/home/me/.local/bin"));
        assert_eq!(user_bin("macos", home, None), Path::new("/home/me/.local/bin"));
        let local = Path::new("C:/Users/me/AppData/Local");
        assert_eq!(user_bin("windows", home, Some(local)), local.join("Programs").join("Orbit"));
        assert_eq!(shell_file("/bin/zsh", "macos", home), home.join(".zshrc"));
        assert_eq!(shell_file("/bin/bash", "macos", home), home.join(".bash_profile"));
        assert_eq!(shell_file("/usr/bin/bash", "linux", home), home.join(".bashrc"));
        assert_eq!(shell_file("", "linux", home), home.join(".profile"));
    }

    #[test]
    fn path_is_added_once_and_the_old_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("orbit-cli-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rc = dir.join(".zshrc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&rc, "alias ll='ls -l'\n").unwrap();
        assert!(add_to_path(&rc, Path::new("/home/me/.local/bin")).unwrap());
        assert!(!add_to_path(&rc, Path::new("/home/me/.local/bin")).unwrap());
        let text = std::fs::read_to_string(&rc).unwrap();
        assert!(text.starts_with("alias ll='ls -l'\n"));
        assert_eq!(text.matches(MARK).count(), 1);
        assert!(text.contains("export PATH=\"/home/me/.local/bin:$PATH\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_is_put_in_place_and_found() {
        let dir = std::env::temp_dir().join(format!("orbit-cli-put-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("bundled");
        std::fs::write(&from, "new").unwrap();
        let bin = dir.join("bin");
        assert_eq!(find([bin.clone()], "linux"), None);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("orbit"), "old").unwrap();
        let at = put(&from, &bin, "linux").unwrap();
        assert_eq!(std::fs::read_to_string(&at).unwrap(), "new");
        assert_eq!(find([dir.join("none"), bin.clone()], "linux"), Some(at));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
