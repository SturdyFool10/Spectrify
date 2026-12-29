//! Starting Spectrify with the computer: the system's own list of programs to start when you log in is written or cleared to match
//! `startup.launch_at_login`, and says to start the editor or the daemon (`startup.mode`).
//!
//! * Linux (and the BSDs): an XDG autostart entry, `~/.config/autostart/spectrify.desktop`, which KDE, GNOME, Xfce and the like all read.
//! * Windows: the `Run` key of the current user.
//! * macOS: a launch agent, `~/Library/LaunchAgents/com.sturdyfool10.spectrify.plist`.

use crate::settings::{StartMode, StartupSettings};
use std::path::{Path, PathBuf};

const NAME: &str = "Spectrify";
const FILE_STEM: &str = "spectrify";
const MAC_LABEL: &str = "com.sturdyfool10.spectrify";
const WINDOWS_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// The arguments after the program: `--daemon` for the daemon, none for the window.
pub fn arguments(mode: StartMode) -> Vec<&'static str> {
    match mode {
        StartMode::Window => Vec::new(),
        StartMode::Daemon => vec!["--daemon"],
    }
}

/// A word of an `Exec` line as the Desktop Entry specification wants it: in double quotes when it has anything but plain characters, with `"`, `` ` ``,
/// `$` and `\` escaped, and `%` doubled (a field code otherwise).
pub fn quote_exec(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@=,".contains(c));
    if plain {
        return word.to_string();
    }
    let mut out = String::from("\"");
    for c in word.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The text of the autostart entry for a program at `exe`.
pub fn desktop_entry(exe: &Path, mode: StartMode) -> String {
    let exec = std::iter::once(quote_exec(&exe.to_string_lossy())).chain(arguments(mode).into_iter().map(str::to_string)).collect::<Vec<_>>().join(" ");
    let what = match mode {
        StartMode::Window => "Spectrify, the editor",
        StartMode::Daemon => "Spectrify, running without a window",
    };
    format!("[Desktop Entry]\nType=Application\nVersion=1.0\nName={NAME}\nComment={what}\nExec={exec}\nTerminal=false\nStartupNotify=false\nX-GNOME-Autostart-enabled=true\n")
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The text of the macOS launch agent for a program at `exe`.
pub fn launch_agent(exe: &Path, mode: StartMode) -> String {
    let args: String = std::iter::once(xml(&exe.to_string_lossy())).chain(arguments(mode).into_iter().map(str::to_string)).map(|a| format!("        <string>{a}</string>\n")).collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n    <key>Label</key>\n    <string>{MAC_LABEL}</string>\n    <key>ProgramArguments</key>\n    <array>\n{args}    </array>\n    <key>RunAtLoad</key>\n    <true/>\n</dict>\n</plist>\n"
    )
}

/// The command the Windows `Run` key holds.
pub fn windows_command(exe: &Path, mode: StartMode) -> String {
    std::iter::once(format!("\"{}\"", exe.to_string_lossy())).chain(arguments(mode).into_iter().map(str::to_string)).collect::<Vec<_>>().join(" ")
}

/// Where the entry is kept, on the systems that keep it in a file.
pub fn entry_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|h| h.join("Library/LaunchAgents").join(format!("{MAC_LABEL}.plist")));
    }
    if cfg!(windows) {
        return None;
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| home.map(|h| h.join(".config")))?;
    Some(config.join("autostart").join(format!("{FILE_STEM}.desktop")))
}

fn entry_text(exe: &Path, mode: StartMode) -> String {
    if cfg!(target_os = "macos") { launch_agent(exe, mode) } else { desktop_entry(exe, mode) }
}

/// Writes the entry file (making its folder) if it is not already exactly this. Whether it changed.
pub fn write_entry(path: &Path, text: &str) -> std::io::Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|now| now == text) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    Ok(true)
}

/// Removes the entry file. Whether there was one.
pub fn remove_entry(path: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn windows_run(add: Option<String>) -> Result<(), String> {
    let mut cmd = std::process::Command::new("reg");
    let deleting = add.is_none();
    match add {
        Some(value) => cmd.args(["add", WINDOWS_KEY, "/v", NAME, "/t", "REG_SZ", "/d", &value, "/f"]),
        None => cmd.args(["delete", WINDOWS_KEY, "/v", NAME, "/f"]),
    };
    let out = cmd.output().map_err(|e| format!("could not run reg: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // taking out what is not there is not a failure
    if out.status.success() || (deleting && (stderr.contains("unable to find") || stderr.contains("cannot find"))) { Ok(()) } else { Err(stderr) }
}

/// Makes the system's start-up list say what `s` says. A sentence for the status line.
pub fn apply(s: &StartupSettings) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("could not tell where the program is: {e}"))?;
    apply_for(s, &exe, entry_path().as_deref())
}

/// [`apply`] for a program at `exe` and an entry kept at `path` (`None` on Windows, which keeps it in the registry).
pub fn apply_for(s: &StartupSettings, exe: &Path, path: Option<&Path>) -> Result<String, String> {
    let how = match s.mode {
        StartMode::Window => "the editor",
        StartMode::Daemon => "the daemon, with no window",
    };
    if cfg!(windows) && path.is_none() {
        return if s.launch_at_login {
            windows_run(Some(windows_command(exe, s.mode))).map(|()| format!("Starts with the computer: {how}."))
        } else {
            windows_run(None).map(|()| "Does not start with the computer.".into())
        };
    }
    let Some(path) = path else { return Err("this system has no known place for start-up entries".into()) };
    if s.launch_at_login {
        write_entry(path, &entry_text(exe, s.mode)).map(|_| format!("Starts with the computer: {how} ({}).", path.display())).map_err(|e| format!("could not write {}: {e}", path.display()))
    } else {
        remove_entry(path).map(|_| "Does not start with the computer.".to_string()).map_err(|e| format!("could not remove {}: {e}", path.display()))
    }
}

/// Whether the system's list says what `s` says (so a program that was moved, or a list edited by hand, can be put right).
pub fn is_current(s: &StartupSettings) -> bool {
    let Ok(exe) = std::env::current_exe() else { return true };
    match entry_path() {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(now) => s.launch_at_login && now == entry_text(&exe, s.mode),
            Err(_) => !s.launch_at_login,
        },
        // the registry: not looked at; written again each time it is asked for
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exe() -> PathBuf {
        PathBuf::from("/opt/Spectrify/spectrify-gui")
    }

    #[test]
    fn the_autostart_entry_starts_the_editor_or_the_daemon() {
        let window = desktop_entry(&exe(), StartMode::Window);
        assert!(window.contains("[Desktop Entry]") && window.contains("Type=Application") && window.contains("Terminal=false"));
        assert!(window.contains("\nExec=/opt/Spectrify/spectrify-gui\n"), "{window}");
        let daemon = desktop_entry(&exe(), StartMode::Daemon);
        assert!(daemon.contains("\nExec=/opt/Spectrify/spectrify-gui --daemon\n"), "{daemon}");
    }

    #[test]
    fn a_path_with_spaces_or_odd_characters_is_quoted_the_way_the_specification_says() {
        assert_eq!(quote_exec("/usr/bin/spectrify-gui"), "/usr/bin/spectrify-gui");
        assert_eq!(quote_exec("/home/me/My Programs/spectrify-gui"), "\"/home/me/My Programs/spectrify-gui\"");
        assert_eq!(quote_exec("/tmp/a\"b$c`d\\e%f"), "\"/tmp/a\\\"b\\$c\\`d\\\\e%%f\"");
        let entry = desktop_entry(Path::new("/home/me/My Programs/spectrify-gui"), StartMode::Daemon);
        assert!(entry.contains("Exec=\"/home/me/My Programs/spectrify-gui\" --daemon"), "{entry}");
    }

    #[test]
    fn the_launch_agent_and_the_windows_command_carry_the_same_arguments() {
        let plist = launch_agent(Path::new("/Applications/Spectrify & Co/spectrify-gui"), StartMode::Daemon);
        assert!(plist.contains("<string>/Applications/Spectrify &amp; Co/spectrify-gui</string>") && plist.contains("<string>--daemon</string>") && plist.contains("<key>RunAtLoad</key>"), "{plist}");
        assert!(!launch_agent(&exe(), StartMode::Window).contains("--daemon"));
        assert_eq!(windows_command(Path::new(r"C:\Program Files\Spectrify\spectrify-gui.exe"), StartMode::Daemon), r#""C:\Program Files\Spectrify\spectrify-gui.exe" --daemon"#);
        assert_eq!(windows_command(Path::new(r"C:\s\g.exe"), StartMode::Window), r#""C:\s\g.exe""#);
    }

    #[cfg(not(windows))]
    #[test]
    fn switching_it_on_writes_the_entry_changing_the_mode_rewrites_it_and_switching_it_off_removes_it() {
        let dir = std::env::temp_dir().join(format!("spectrify-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("autostart").join("spectrify.desktop");
        let on = |mode| StartupSettings { launch_at_login: true, mode };
        let said = apply_for(&on(StartMode::Window), &exe(), Some(&path)).unwrap();
        assert!(said.contains("the editor"), "{said}");
        assert!(std::fs::read_to_string(&path).unwrap().contains("Exec=/opt/Spectrify/spectrify-gui\n"));
        apply_for(&on(StartMode::Daemon), &exe(), Some(&path)).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("--daemon"));
        // already right: nothing is written again
        assert_eq!(write_entry(&path, &desktop_entry(&exe(), StartMode::Daemon)).unwrap(), false);
        let said = apply_for(&StartupSettings { launch_at_login: false, ..on(StartMode::Daemon) }, &exe(), Some(&path)).unwrap();
        assert!(said.contains("Does not start"), "{said}");
        assert!(!path.exists());
        // off when it was already off is not an error
        apply_for(&StartupSettings::default(), &exe(), Some(&path)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
