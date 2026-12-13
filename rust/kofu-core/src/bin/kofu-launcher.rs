use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use kofu_core::prepend_library_paths;

fn resolve_exe_dir() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            return parent.to_path_buf();
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn build_target_command(exe_dir: &Path) -> Command {
    #[cfg(target_os = "windows")]
    let (bundled_name, venv_rel, fallback_py) = ("kofu.exe", Path::new("env/Scripts/python.exe"), "python");
    #[cfg(not(target_os = "windows"))]
    let (bundled_name, venv_rel, fallback_py) = ("kofu", Path::new("env/bin/python"), "python3");

    let bundled = exe_dir.join(bundled_name);
    if bundled.is_file() {
        return Command::new(bundled);
    }

    let dist_bin = exe_dir.join("dist").join("kofu").join(bundled_name);
    if dist_bin.is_file() {
        return Command::new(dist_bin);
    }

    let main_py = exe_dir.join("main.py");
    let venv_py = exe_dir.join(venv_rel);
    let mut cmd = if venv_py.is_file() {
        Command::new(venv_py)
    } else {
        Command::new(fallback_py)
    };
    cmd.arg(main_py);
    cmd
}

fn main() -> ExitCode {
    let exe_dir = resolve_exe_dir();
    let _ = env::set_current_dir(&exe_dir);
    prepend_library_paths(&exe_dir);

    let mut cmd = build_target_command(&exe_dir);
    cmd.args(env::args_os().skip(1));

    match cmd.status() {
        Ok(status) => {
            if let Some(code) = status.code() {
                ExitCode::from((code & 0xFF) as u8)
            } else if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            eprintln!("Error ejecutando Kofu: {err}");
            ExitCode::FAILURE
        }
    }
}
