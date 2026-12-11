//! Starts games, launchers and uninstallers.

use crate::scan::Action;
use std::collections::HashMap;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};

/// Don't flash a console window when going through `cmd`.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn run(action: &Action) -> io::Result<()> {
    match action {
        // Handed to whichever app registered the link (not explorer.exe <uri>,
        // which misreads links with query strings and opens a folder instead).
        Action::Uri(uri) => open_link(uri),
        Action::ShellCommand(line) => {
            let (program, params) = split_command_line(line)
                .ok_or_else(|| io::Error::other(format!("couldn't find the program in {line}")))?;
            shell_execute(program.to_string_lossy().into_owned(), params)
        }
        Action::StoreApp(app_id) => {
            Command::new("explorer.exe").arg(format!(r"shell:AppsFolder\{app_id}")).spawn().map(|_| ())
        }
        Action::Exe { path, args, working_dir } => {
            let mut command = Command::new(path);
            command.args(args);
            if let Some(dir) = working_dir.as_ref().or(path.parent().map(|p| p.to_path_buf()).as_ref()) {
                command.current_dir(dir);
            }
            command.spawn().map(|_| ())
        }
        // `/S /C "<line>"` makes cmd strip exactly the outer quotes we add and
        // run the line verbatim, nested quotes and all.
        Action::CommandLine(line) => Command::new("cmd")
            .raw_arg(format!("/S /C \"{line}\""))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ()),
        // The game's page in the Xbox app; its Store page if the id can't be found.
        // Usually looked up already (see look_up_xbox_pages), so it opens at once.
        Action::XboxAppPage(family_name) => {
            if let Some(id) = XBOX_PRODUCT_IDS.lock().unwrap().get(family_name).cloned() {
                return open_link(&xbox_app_link(&id));
            }
            let family_name = family_name.clone();
            // Not looked up yet: a quick web request, off the UI thread.
            std::thread::spawn(move || {
                let link = match look_up_xbox_page(&family_name) {
                    Some(id) => xbox_app_link(&id),
                    None => format!("ms-windows-store://pdp/?PFN={family_name}"),
                };
                let _ = open_link(&link);
            });
            Ok(())
        }
    }
}

/// Opens File Explorer at `path`'s folder with `path` selected.
pub fn show_in_folder(path: &Path) -> io::Result<()> {
    Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn().map(|_| ())
}

/// Each Xbox game's Store product id, by package family name: looked up once,
/// so its Show in Xbox app link needs no web request when it's clicked.
static XBOX_PRODUCT_IDS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// Looks up (in the background) the Xbox app pages of these package families
/// that aren't known yet.
pub fn look_up_xbox_pages(family_names: Vec<String>) {
    let missing: Vec<String> = {
        let known = XBOX_PRODUCT_IDS.lock().unwrap();
        family_names.into_iter().filter(|name| !known.contains_key(name)).collect()
    };
    if missing.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for name in missing {
            look_up_xbox_page(&name);
        }
    });
}

fn look_up_xbox_page(family_name: &str) -> Option<String> {
    let id = mulch_posters::store_product_id(family_name)?;
    XBOX_PRODUCT_IDS.lock().unwrap().insert(family_name.to_string(), id.clone());
    Some(id)
}

fn xbox_app_link(product_id: &str) -> String {
    format!("msxbox://game/?productId={product_id}")
}

/// Opens a link with the app registered for it, as if it were clicked.
/// It waits for the link handler: do not call it on the UI thread.
pub fn open_link(link: &str) -> io::Result<()> {
    shell_execute(link.to_owned(), String::new())
}

/// Opens `file` (a link or a program, with `params`) as if it were clicked.
/// A program that needs administrator rights asks for them. ShellExecute
/// needs COM on its thread, so it gets a thread of its own.
fn shell_execute(file: String, params: String) -> io::Result<()> {
    std::thread::spawn(move || {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{HSTRING, PCWSTR, w};
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let params_w = HSTRING::from(&params);
        let params_ptr = if params.is_empty() { PCWSTR::null() } else { PCWSTR(params_w.as_ptr()) };
        let result = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(&file), params_ptr, None, SW_SHOWNORMAL) };
        // Values above 32 mean it worked.
        if result.0 as isize > 32 { Ok(()) } else { Err(io::Error::other(format!("couldn't open {file}"))) }
    })
    .join()
    .unwrap_or_else(|_| Err(io::Error::other("the link handler stopped")))
}

/// Splits a registry command line into its program and the rest. The
/// program can be in quotes, or not in quotes and with spaces in its path
/// (`C:\Program Files\Game\unins000.exe /x`): then the shortest start of
/// the line that is a file is the program, as Windows itself reads it.
fn split_command_line(line: &str) -> Option<(PathBuf, String)> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((PathBuf::from(&rest[..end]), rest[end + 1..].trim().to_string()));
    }
    let mut ends: Vec<usize> = line.match_indices(' ').map(|(ix, _)| ix).collect();
    ends.push(line.len());
    ends.into_iter()
        .map(|end| (&line[..end], line[end..].trim()))
        .find(|(program, _)| Path::new(program).is_file())
        // A program on the PATH (MsiExec.exe /X{...}).
        .or_else(|| line.split_once(' ').or(Some((line, ""))))
        .map(|(program, params)| (PathBuf::from(program), params.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_registry_command_lines() {
        let quoted = r#""C:\Program Files\Game\uninstall.exe" -uninstall=gta3"#;
        assert_eq!(
            split_command_line(quoted),
            Some((PathBuf::from(r"C:\Program Files\Game\uninstall.exe"), "-uninstall=gta3".into()))
        );
        assert_eq!(
            split_command_line(r#""C:\unins000.exe""#),
            Some((PathBuf::from(r"C:\unins000.exe"), String::new()))
        );
        // Not in quotes: the shortest start of the line that is a file.
        let windows = std::env::var("SystemRoot").unwrap();
        let line = format!(r"{windows}\System32\notepad.exe /x");
        assert_eq!(
            split_command_line(&line),
            Some((PathBuf::from(format!(r"{windows}\System32\notepad.exe")), "/x".into()))
        );
        // A program on the PATH.
        assert_eq!(split_command_line("MsiExec.exe /X{1234}"), Some((PathBuf::from("MsiExec.exe"), "/X{1234}".into())));
    }
    use std::time::{Duration, Instant};

    /// Battle.net uninstall strings look like
    /// `"C:\...\Blizzard Uninstaller.exe" --uid=wow --displayname="World of Warcraft"`;
    /// the quoted, spaced parts must reach the program untouched.
    #[test]
    fn command_lines_run_verbatim() {
        let out = std::env::temp_dir().join(format!("mulch-cmdline-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let line =
            format!(r#""C:\Windows\System32\cmd.exe" /c echo --displayname="World of Warcraft"> "{}""#, out.display());
        run(&Action::CommandLine(line)).unwrap();

        let started = Instant::now();
        let text = loop {
            if let Ok(text) = std::fs::read_to_string(&out) {
                if !text.is_empty() {
                    break text;
                }
            }
            assert!(started.elapsed() < Duration::from_secs(5), "command never ran");
            std::thread::sleep(Duration::from_millis(50));
        };
        let _ = std::fs::remove_file(&out);
        assert_eq!(text.trim(), r#"--displayname="World of Warcraft""#);
    }
}
