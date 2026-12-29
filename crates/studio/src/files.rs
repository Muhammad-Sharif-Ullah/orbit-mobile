//! The project folder shown in the desktop's explorer: its flow files as a tree, and the file
//! operations the explorer offers (new, rename, duplicate, move to the Trash).

use std::path::{Path, PathBuf};

/// Folders never worth showing (build output, dependencies, VCS data).
const SKIP: &[&str] = &["target", "node_modules", "build", "dist", "Pods", "DerivedData"];

/// YAML files under `root` (sorted, folders before their files' siblings by path), at most
/// `depth` folders deep and `max` files, skipping hidden and build folders.
pub fn flow_files(root: &Path, depth: usize, max: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, depth, max, &mut out);
    out.sort();
    out
}

fn walk(dir: &Path, depth: usize, max: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if out.len() >= max {
            return;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if depth > 0 && !SKIP.contains(&name) {
                walk(&p, depth - 1, max, out);
            }
        } else if p.extension().is_some_and(|e| e == "yaml" || e == "yml") && !is_app_model(&p) {
            out.push(p);
        }
    }
}

/// One row of the project tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: PathBuf,
    /// Folders below the project root (0 for its direct children).
    pub depth: usize,
    pub is_dir: bool,
}

/// The project's folders and flow files as a tree, in display order: folders first, then
/// files, each sorted by name. A folder is shown when it holds a flow somewhere below it or is
/// empty (just created); folders full of other files (sources, assets) are left out.
pub fn project_tree(root: &Path, depth: usize, max: usize) -> Vec<TreeEntry> {
    let mut out = Vec::new();
    tree(root, 0, depth, max, &mut out);
    out
}

/// Adds `dir`'s rows; returns whether anything worth showing was found.
fn tree(dir: &Path, level: usize, depth: usize, max: usize, out: &mut Vec<TreeEntry>) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        // Env files hold the values flows read, so they are shown to edit; other dot files
        // (.git, .DS_Store) are not.
        if p.is_file() && is_env_file(&p) {
            files.push(p);
            continue;
        }
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if !SKIP.contains(&name) && !is_bundle(name) {
                dirs.push(p);
            }
        } else if p.extension().is_some_and(|e| e == "yaml" || e == "yml") && !is_app_model(&p) {
            files.push(p);
        }
    }
    dirs.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    files.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    let mut found = !files.is_empty();
    for d in dirs {
        if out.len() >= max {
            break;
        }
        let at = out.len();
        out.push(TreeEntry { path: d.clone(), depth: level, is_dir: true });
        let empty = std::fs::read_dir(&d).map(|mut r| r.next().is_none()).unwrap_or(false);
        let keep = depth > 0 && tree(&d, level + 1, depth - 1, max, out);
        if keep || empty {
            found = true;
        } else {
            out.truncate(at);
        }
    }
    for f in files {
        if out.len() >= max {
            break;
        }
        out.push(TreeEntry { path: f, depth: level, is_dir: false });
    }
    found
}

/// Why a file operation was refused or failed, in words for the status line.
pub type FileResult<T> = Result<T, String>;

/// `stem.ext`, or `stem 2.ext`, `stem 3.ext`… : the first name not taken in `dir`.
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let name = |n: usize| {
        let base = if n == 1 { stem.to_string() } else { format!("{stem} {n}") };
        if ext.is_empty() { base } else { format!("{base}.{ext}") }
    };
    (1..).map(|n| dir.join(name(n))).find(|p| !p.exists()).unwrap_or_else(|| dir.join(stem))
}

/// A file or folder name typed by the user: one path part, no separators.
pub fn check_name(name: &str) -> FileResult<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("the name is empty".into());
    }
    if name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!("“{name}” is not a valid name: no slashes"));
    }
    Ok(name)
}

/// An env file (`.env`, `.testenv`, `dev.env`): plain `NAME=value` text, not a flow.
pub fn is_env_file(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    (name.starts_with('.') && name.contains("env") && !name.contains(".yaml") && !name.contains(".yml"))
        || name.ends_with(".env")
}

/// A new flow file in `dir` with `text`, named `new-flow.yaml` (or the next free name).
pub fn create_flow(dir: &Path, text: &str) -> FileResult<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = unique_path(dir, "new-flow", "yaml");
    std::fs::write(&path, text).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    Ok(path)
}

/// A new env file in `dir`: `.env` when there is none yet, else `new.env`, `new 2.env`…
pub fn create_env(dir: &Path) -> FileResult<PathBuf> {
    let first = dir.join(".env");
    let path = if first.exists() { unique_path(dir, "new", "env") } else { first };
    let text = "# Values for ${NAME} in flows: one NAME=value per line. Keep this file private.\n";
    std::fs::write(&path, text).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    Ok(path)
}

/// A new, empty folder in `dir`.
pub fn create_folder(dir: &Path) -> FileResult<PathBuf> {
    let path = unique_path(dir, "new-folder", "");
    std::fs::create_dir_all(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    Ok(path)
}

/// Rename in place; a flow keeps a YAML extension when the new name has none.
pub fn rename(path: &Path, new_name: &str) -> FileResult<PathBuf> {
    let mut name = check_name(new_name)?.to_string();
    if path.is_file() && !(name.ends_with(".yaml") || name.ends_with(".yml")) && !crate::subflow::is_env_name(&name) {
        name.push_str(".yaml");
    }
    let parent = path.parent().ok_or("this item cannot be renamed")?;
    let target = parent.join(&name);
    if target == path {
        return Ok(target);
    }
    if target.exists() {
        return Err(format!("{} already exists; choose another name", target.display()));
    }
    std::fs::rename(path, &target).map_err(|e| format!("cannot rename {}: {e}", path.display()))?;
    Ok(target)
}

/// Where `path` is after `from` was renamed to `to`; `None` when it is not affected.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // Joining an empty rest would add a slash (`main.yaml/`), and a file cannot be saved there.
    Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
}

/// Write a flow through a temporary file next to it, so a crash never leaves half a flow.
pub fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("yaml.orbit-tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path))
}

/// A copy next to the file: `login copy.yaml`.
pub fn duplicate(path: &Path) -> FileResult<PathBuf> {
    let parent = path.parent().ok_or("this file cannot be copied")?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let target = unique_path(parent, &format!("{stem} copy"), &ext);
    std::fs::copy(path, &target).map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
    Ok(target)
}

/// Whether `path` is one of a project's example flows: inside an `examples` folder, looking up
/// no further than the repository's root (so a project kept in `~/examples/app` is not one).
/// Copies (`settings copy.yaml`, `settings copy 2.yaml`) are the user's own.
pub fn is_example(path: &Path) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let base = stem.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
    if base.ends_with(" copy") {
        return false;
    }
    for dir in path.ancestors().skip(1) {
        if dir.join(".git").exists() {
            return false;
        }
        if dir.file_name().is_some_and(|n| n == "examples") {
            return true;
        }
    }
    false
}

/// Recording into an example would change a file meant to stay as it is: save `text` (the
/// flow as edited so far) as a copy next to it, `settings copy.yaml`, and return its path.
pub fn copy_for_recording(example: &Path, text: &str) -> FileResult<PathBuf> {
    let parent = example.parent().ok_or("this example cannot be copied; save the flow under another name first")?;
    let stem = example.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let target = unique_path(parent, &format!("{stem} copy"), "yaml");
    std::fs::write(&target, text).map_err(|e| {
        format!("not recorded: cannot copy the example to {} ({e}); open or create a flow elsewhere", target.display())
    })?;
    Ok(target)
}

/// Move into the user's Trash (recoverable), never delete outright.
pub fn move_to_trash(path: &Path) -> FileResult<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("HOME is not set; cannot find the Trash")?;
    let trash = if cfg!(target_os = "macos") { home.join(".Trash") } else { home.join(".local/share/Trash/files") };
    move_into(path, &trash)
}

fn move_into(path: &Path, trash: &Path) -> FileResult<PathBuf> {
    std::fs::create_dir_all(trash).map_err(|e| format!("cannot open the Trash ({}): {e}", trash.display()))?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let target = unique_path(trash, &stem, if path.is_dir() { "" } else { &ext });
    std::fs::rename(path, &target)
        .map_err(|e| format!("cannot move {} to the Trash: {e}; move it there in Finder", path.display()))?;
    Ok(target)
}

/// Recently opened project folders, newest first (at most 10), kept in Orbit's settings.
pub fn recent_projects() -> Vec<PathBuf> {
    recent_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| t.lines().map(PathBuf::from).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

/// Put `dir` first in the recent projects.
pub fn remember_project(dir: &Path) -> FileResult<()> {
    let file =
        recent_file().ok_or("there is no folder for settings; set HOME (APPDATA on Windows) and start Orbit again")?;
    let mut list = recent_projects();
    list.retain(|p| p != dir);
    list.insert(0, dir.to_path_buf());
    list.truncate(10);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
    std::fs::write(&file, text.join("\n")).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

fn recent_file() -> Option<PathBuf> {
    Some(crate::look::config_dir(|v| std::env::var_os(v), std::env::consts::OS)?.join("recent-projects"))
}

/// Folders that are really one item to their tools (Xcode projects, app bundles…): never
/// flows inside, only tool settings.
fn is_bundle(name: &str) -> bool {
    const EXT: &[&str] = &[
        "xcodeproj",
        "xcworkspace",
        "xcassets",
        "xcframework",
        "framework",
        "app",
        "bundle",
        "lproj",
        "dSYM",
        "playground",
        "xctest",
        "xcresult",
    ];
    name.rsplit_once('.').is_some_and(|(_, ext)| EXT.contains(&ext))
}

/// Simulated-app models (`--mock app.yaml`) are YAML too, but not flows.
fn is_app_model(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n == "app.yaml")
}

/// Where to work when Orbit was opened from its icon: those start it in `/`, the home folder or
/// next to the program, none of which is a project. `None` when `cwd` is a folder someone chose.
pub fn folder_when_opened(cwd: &Path, exe: &Path, home: &Path, recent: &[PathBuf]) -> Option<PathBuf> {
    let no_project = |p: &Path| {
        p.parent().is_none() || p == home || exe.parent() == Some(p) || p.file_name().is_some_and(|n| n == "System32")
    };
    if !no_project(cwd) {
        return None;
    }
    Some(recent.iter().find(|p| !no_project(p)).cloned().unwrap_or_else(|| home.join("Orbit")))
}

/// A new empty file `<folder>/<name>-<number>.<ext>` in `project`, with the first free number.
pub fn next_file(project: &Path, folder: &str, name: &str, ext: &str) -> Result<PathBuf, String> {
    let dir = project.join(folder);
    let failed = |e: std::io::Error| format!("could not save in {}: {e}; open another project folder", dir.display());
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let name: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "device" } else { name };
    for n in 1..=u32::MAX {
        let file = dir.join(format!("{name}-{n}.{ext}"));
        // Never over an older file, also when two are made at once.
        match std::fs::File::create_new(&file) {
            Ok(_) => return Ok(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(e)),
        }
    }
    Err(format!("{} is full; move some files away", dir.display()))
}

/// Where `text` names one of `files`, in order: what a click there opens.
pub fn named_in(text: &str, files: &[PathBuf]) -> Vec<(std::ops::Range<usize>, PathBuf)> {
    let mut found: Vec<_> = files
        .iter()
        .filter_map(|f| {
            let name = f.display().to_string();
            text.find(&name).map(|at| (at..at + name.len(), f.clone()))
        })
        .collect();
    found.sort_by_key(|(r, _)| r.start);
    found.dedup_by_key(|(r, _)| r.start);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_opens_the_last_project_or_the_orbit_folder() {
        let (home, exe) = (Path::new("/home/me"), Path::new("/apps/orbit/orbit-desktop"));
        let open = |cwd: &str, recent: &[&str]| {
            folder_when_opened(Path::new(cwd), exe, home, &recent.iter().map(PathBuf::from).collect::<Vec<_>>())
        };
        assert_eq!(open("/work/shop", &["/work/other"]), None, "started in a project from a terminal");
        for cwd in ["/", "/home/me", "/apps/orbit", "/win/System32"] {
            assert_eq!(open(cwd, &["/work/shop"]), Some("/work/shop".into()), "{cwd}");
            assert_eq!(open(cwd, &[]), Some(home.join("Orbit")), "{cwd}");
        }
        assert_eq!(
            open("/", &["/", "/home/me", "/work/shop"]),
            Some("/work/shop".into()),
            "not back to the same place"
        );
    }

    #[test]
    fn finds_flows_and_skips_noise() {
        let dir = std::env::temp_dir().join(format!("orbit-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for f in ["a.yaml", "sub/b.yml", "sub/deep/c.yaml", ".hidden/d.yaml", "target/e.yaml", "app.yaml", "f.txt"] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
        }
        let names: Vec<String> = flow_files(&dir, 1, 100)
            .iter()
            .map(|p| p.strip_prefix(&dir).unwrap().display().to_string().replace('\\', "/"))
            .collect();
        assert_eq!(names, vec!["a.yaml", "sub/b.yml"]);
        assert_eq!(flow_files(&dir, 5, 1).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_shows_flow_folders_and_empty_ones_only() {
        let dir = std::env::temp_dir().join(format!("orbit-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for f in [
            ".env",
            ".testenv",
            ".hidden",
            "z.yaml",
            "auth/login.yaml",
            "auth/deep/x.yaml",
            "src/main.rs",
            "a.yaml",
            "R.xcodeproj/x/config.yml",
        ] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
        }
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        std::fs::create_dir_all(dir.join("App.xcworkspace/swiftpm")).unwrap();
        let rows: Vec<(String, usize, bool)> = project_tree(&dir, 4, 100)
            .into_iter()
            .map(|e| (e.path.strip_prefix(&dir).unwrap().display().to_string().replace('\\', "/"), e.depth, e.is_dir))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("auth".into(), 0, true),
                ("auth/deep".into(), 1, true),
                ("auth/deep/x.yaml".into(), 2, false),
                ("auth/login.yaml".into(), 1, false),
                ("empty".into(), 0, true),
                (".env".into(), 0, false),
                (".testenv".into(), 0, false),
                ("a.yaml".into(), 0, false),
                ("z.yaml".into(), 0, false),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_copies_examples_only() {
        let dir = std::env::temp_dir().join(format!("orbit-examples-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A repository that itself lives below a folder called `examples`.
        let repo = dir.join("examples/app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("examples/android")).unwrap();
        let example = repo.join("examples/android/settings.yaml");
        std::fs::write(&example, "original").unwrap();
        assert!(is_example(&example));
        assert!(!is_example(&repo.join("flows/login.yaml")));
        let copy = copy_for_recording(&example, "edited").unwrap();
        assert_eq!(copy.file_name().unwrap(), "settings copy.yaml");
        assert!(!is_example(&copy) && !is_example(&copy.with_file_name("settings copy 2.yaml")));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "edited");
        assert_eq!(std::fs::read_to_string(&example).unwrap(), "original");
        assert_eq!(copy_for_recording(&example, "x").unwrap().file_name().unwrap(), "settings copy 2.yaml");
        assert!(copy_for_recording(&dir.join("missing/a.yaml"), "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_env_file_never_overwrites_one() {
        let dir = std::env::temp_dir().join(format!("orbit-newenv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(create_env(&dir).unwrap(), dir.join(".env"));
        assert_eq!(create_env(&dir).unwrap(), dir.join("new.env"));
        let renamed = rename(&dir.join("new.env"), ".testenv").unwrap();
        assert_eq!(renamed, dir.join(".testenv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_renamed_flow_can_still_be_saved() {
        let dir = std::env::temp_dir().join(format!("orbit-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let old = create_flow(&dir, "old").unwrap();
        let new = rename(&old, "main").unwrap();
        let open = moved(&old, &old, &new).unwrap();
        // Compared as text: `Path` calls `main.yaml` and `main.yaml/` equal, the system does not.
        assert_eq!(open.as_os_str(), new.as_os_str());
        save(&open, "recorded").unwrap();
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "recorded");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file is left");
        // A file in a renamed folder, and one elsewhere.
        let (from, to) = (Path::new("/p/a"), Path::new("/p/b"));
        assert_eq!(moved(Path::new("/p/a/x.yaml"), from, to), Some(PathBuf::from("/p/b/x.yaml")));
        assert_eq!(moved(Path::new("/p/c.yaml"), from, to), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_operations() {
        let dir = std::env::temp_dir().join(format!("orbit-fileops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = create_flow(&dir, "steps:\n").unwrap();
        assert_eq!(a.file_name().unwrap(), "new-flow.yaml");
        let b = create_flow(&dir, "steps:\n").unwrap();
        assert_eq!(b.file_name().unwrap(), "new-flow 2.yaml");
        let renamed = rename(&b, "login").unwrap();
        assert_eq!(renamed.file_name().unwrap(), "login.yaml");
        assert!(rename(&a, "login.yaml").is_err(), "an existing name is refused");
        assert!(rename(&a, "../x").is_err());
        let copy = duplicate(&renamed).unwrap();
        assert_eq!(copy.file_name().unwrap(), "login copy.yaml");
        let folder = create_folder(&dir).unwrap();
        assert!(folder.is_dir());
        let trash = dir.join("trash");
        let moved = move_into(&copy, &trash).unwrap();
        assert!(!copy.exists() && moved.exists());
        let moved_dir = move_into(&folder, &trash).unwrap();
        assert!(moved_dir.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_files_are_found_in_a_message() {
        let a = PathBuf::from("/p/recordings/iPad mini-1.mp4");
        let b = PathBuf::from("/p/recordings/iPad mini-2.mp4");
        let text = format!("video saved: {}, {} (2 parts)", a.display(), b.display());
        let found = named_in(&text, &[b.clone(), a.clone(), PathBuf::from("/p/other.png")]);
        let names: Vec<_> = found.iter().map(|(r, p)| (&text[r.clone()], p.clone())).collect();
        assert_eq!(names, [("/p/recordings/iPad mini-1.mp4", a.clone()), ("/p/recordings/iPad mini-2.mp4", b)]);
        // Only what Orbit saved: any other path in a message stays text.
        assert_eq!(named_in("the app says /etc/hosts", &[a]), []);
    }
}
