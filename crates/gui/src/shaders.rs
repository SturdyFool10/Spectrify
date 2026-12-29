//! The shaders the user wrote or imported: `*.slang` files in the effects folder, checked as they change.
//!
//! An effect is a Slang file with a `//!` header (see `docs/WRITING_EFFECTS.md`): name, description and `param` lines that the layer
//! panel turns into controls. The file is the effect's source of truth, so the folder is simply watched: save a file in any editor and the
//! layer using it picks the change up, or shows the compiler's message if it does not compile.

use effects::Program;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// One file in the folder.
#[derive(Clone, Debug)]
pub struct UserEffect {
    pub id: String,
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    /// The program if it parses and compiles, else what is wrong with it.
    pub program: Result<Program, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub dir: PathBuf,
    pub effects: Vec<UserEffect>,
    /// Counts up whenever anything in the folder changed, so a watcher can tell.
    pub version: u64,
}

/// The folder and what was last found in it.
#[derive(Clone)]
pub struct Library {
    state: Arc<Mutex<Snapshot>>,
    /// How often the watcher looks (it reads this each time round, so it can be changed while it runs).
    every: Arc<Mutex<Duration>>,
}

/// An effect id from a file name: letters, digits and `_`, so it is safe as a name in a scene.
pub fn id_for(file_stem: &str) -> String {
    let id: String = file_stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' }).collect();
    if id.is_empty() { "effect".into() } else { id }
}

/// Parses and compiles `source` the way the engine will: the header, then Slang. The message is what the author needs to fix it.
pub fn check(id: &str, source: &str) -> Result<Program, String> {
    let program = Program::from_source(id, source).map_err(|e| e.to_string())?;
    slang::Compiler::new().compile(&program).map_err(|e| e.to_string())?;
    Ok(program)
}

/// `~/x` as a path.
pub fn expand_home(p: &str) -> PathBuf {
    expand_home_in(p, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn expand_home_in(p: &str, home: Option<&Path>) -> PathBuf {
    match (p.trim().strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => h.join(rest),
        _ => PathBuf::from(p.trim()),
    }
}

impl Library {
    pub fn new(dir: PathBuf) -> Library {
        Library { state: Arc::new(Mutex::new(Snapshot { dir, effects: Vec::new(), version: 0 })), every: Arc::new(Mutex::new(Duration::from_secs(1))) }
    }

    /// Looks somewhere else from now on: what was found in the old folder is forgotten.
    pub fn set_dir(&self, dir: PathBuf) {
        let mut s = self.state.lock().unwrap();
        if s.dir != dir {
            s.dir = dir;
            s.effects.clear();
            s.version += 1;
        }
    }

    /// How often the watcher looks at the folder.
    pub fn set_interval(&self, every: Duration) {
        *self.every.lock().unwrap() = every.max(Duration::from_millis(100));
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().clone()
    }

    /// Counts up whenever anything in the folder changed; cheap to ask every frame.
    pub fn version(&self) -> u64 {
        self.state.lock().unwrap().version
    }

    pub fn dir(&self) -> PathBuf {
        self.state.lock().unwrap().dir.clone()
    }

    /// Looks at the folder: new or changed files are checked (compiled), vanished ones dropped. Returns whether anything changed.
    /// Compiling takes a moment, so call this from a background thread.
    pub fn refresh(&self) -> bool {
        let (dir, known) = {
            let s = self.state.lock().unwrap();
            (s.dir.clone(), s.effects.clone())
        };
        let mut found: Vec<(String, PathBuf, Option<SystemTime>)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().is_some_and(|x| x == "slang") {
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
                    found.push((stem.to_string(), path.clone(), e.metadata().and_then(|m| m.modified()).ok()));
                }
            }
        }
        found.sort();
        let mut next = Vec::new();
        let mut changed = found.len() != known.len();
        for (stem, path, modified) in found {
            let id = id_for(&stem);
            match known.iter().find(|k| k.path == path && k.modified == modified && k.id == id) {
                Some(same) => next.push(same.clone()),
                None => {
                    changed = true;
                    let program = std::fs::read_to_string(&path).map_err(|e| format!("could not read the file: {e}")).and_then(|src| check(&id, &src));
                    next.push(UserEffect { id, path, modified, program });
                }
            }
        }
        if changed {
            let mut s = self.state.lock().unwrap();
            s.effects = next;
            s.version += 1;
        }
        changed
    }

    /// Copies a shader file into the folder after checking it, and returns its id. The file is not copied if it does not compile.
    pub fn import(&self, from: &Path) -> Result<String, String> {
        let source = std::fs::read_to_string(from).map_err(|e| format!("{}: {e}", from.display()))?;
        let stem = from.file_stem().and_then(|s| s.to_str()).ok_or("that is not a file")?;
        let id = id_for(stem);
        check(&id, &source)?;
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let to = dir.join(format!("{id}.slang"));
        if from.canonicalize().ok() != to.canonicalize().ok() {
            std::fs::write(&to, &source).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        self.refresh();
        Ok(id)
    }

    /// Calls `refresh` every [`interval`](Self::set_interval) on a thread of its own, until the library is dropped everywhere else.
    pub fn watch(&self, every: Duration) {
        self.set_interval(every);
        let (weak, interval) = (Arc::downgrade(&self.state), self.every.clone());
        std::thread::Builder::new()
            .name("spectrify-shaders".into())
            .spawn(move || {
                while let Some(state) = weak.upgrade() {
                    Library { state, every: interval.clone() }.refresh();
                    let wait = *interval.lock().unwrap();
                    std::thread::sleep(wait);
                }
            })
            .ok();
    }
}

/// Opens a folder in the desktop's file manager.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let program = if cfg!(target_os = "windows") { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(program).arg(dir).spawn().map(|_| ()).map_err(|e| format!("{program}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("spectrify-shaders-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const GOOD: &str = "//! name Mine\n//! description Test.\n//! param gain float 1 0 2\nfloat4 effect(Sample s) { return float4(p_gain() * s.uv.x, 0, 0, 1); }\n";

    #[test]
    fn the_example_shaders_compile_and_declare_their_settings() {
        let pointer = check("pointer_glow", include_str!("../../../examples/effects/pointer_glow.slang")).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pointer.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["color", "size", "clock"]);
    }

    #[test]
    fn ids_are_safe_names() {
        assert_eq!(id_for("My Shader-2"), "my_shader_2");
        assert_eq!(id_for(""), "effect");
    }

    #[test]
    fn the_folder_is_read_checked_and_followed() {
        let dir = temp("watch");
        std::fs::write(dir.join("good.slang"), GOOD).unwrap();
        std::fs::write(dir.join("bad.slang"), "float4 effect(Sample s) { return nonsense; }").unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
        let lib = Library::new(dir.clone());
        assert!(lib.refresh());
        let snap = lib.snapshot();
        assert_eq!(snap.effects.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["bad", "good"]);
        assert!(snap.effects[1].program.as_ref().unwrap().params.iter().any(|p| p.name == "gain"));
        assert!(snap.effects[0].program.as_ref().unwrap_err().contains("nonsense"));
        let v = snap.version;
        assert!(!lib.refresh(), "nothing changed");
        assert_eq!(lib.snapshot().version, v);
        // fixing the bad one is noticed
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(dir.join("bad.slang"), GOOD).unwrap();
        assert!(lib.refresh());
        assert!(lib.snapshot().effects[0].program.is_ok());
        // deleting one is noticed too
        std::fs::remove_file(dir.join("good.slang")).unwrap();
        assert!(lib.refresh());
        assert_eq!(lib.snapshot().effects.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_library_can_be_pointed_at_another_folder_while_it_runs() {
        let (one, two) = (temp("dir-one"), temp("dir-two"));
        std::fs::write(one.join("a.slang"), GOOD).unwrap();
        std::fs::write(two.join("b.slang"), GOOD).unwrap();
        let lib = Library::new(one.clone());
        lib.refresh();
        assert_eq!(lib.snapshot().effects.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
        let v = lib.version();
        lib.set_dir(two.clone());
        assert!(lib.version() > v && lib.snapshot().effects.is_empty(), "what the old folder had is forgotten at once");
        lib.set_dir(two.clone());
        assert_eq!(lib.version(), v + 1, "the same folder again changes nothing");
        lib.refresh();
        assert_eq!(lib.snapshot().effects.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["b"]);
        lib.set_interval(Duration::from_millis(1));
        assert!(*lib.every.lock().unwrap() >= Duration::from_millis(100), "never busier than ten looks a second");
        std::fs::remove_dir_all(&one).ok();
        std::fs::remove_dir_all(&two).ok();
    }

    #[test]
    fn importing_copies_a_shader_that_compiles_and_refuses_one_that_does_not() {
        let (src, dst) = (temp("src"), temp("dst").join("effects"));
        std::fs::write(src.join("Cool Glow.slang"), GOOD).unwrap();
        std::fs::write(src.join("broken.slang"), "float4 effect(Sample s) { return oops; }").unwrap();
        let lib = Library::new(dst.clone());
        assert_eq!(lib.import(&src.join("Cool Glow.slang")), Ok("cool_glow".to_string()));
        assert!(dst.join("cool_glow.slang").exists());
        assert!(lib.snapshot().effects.iter().any(|e| e.id == "cool_glow" && e.program.is_ok()));
        let err = lib.import(&src.join("broken.slang")).unwrap_err();
        assert!(err.contains("oops"), "{err}");
        assert!(!dst.join("broken.slang").exists());
        assert!(lib.import(&src.join("missing.slang")).is_err());
        std::fs::remove_dir_all(&src).ok();
    }

    #[test]
    fn home_is_expanded() {
        let home = Path::new("/home/u");
        assert_eq!(expand_home_in("~/a/b.slang", Some(home)), PathBuf::from("/home/u/a/b.slang"));
        assert_eq!(expand_home_in(" /x/y ", Some(home)), PathBuf::from("/x/y"));
        assert_eq!(expand_home_in("~/a", None), PathBuf::from("~/a"));
    }
}
