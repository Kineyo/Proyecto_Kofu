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

fn find_target_binary(exe_dir: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let candidates = [
        exe_dir.join("kofu.exe"),
        exe_dir.join("kofu-tauri.exe"),
        exe_dir.join("dist").join("kofu").join("kofu.exe"),
        exe_dir
            .join("src-tauri")
            .join("target")
            .join("release")
            .join("kofu-tauri.exe"),
    ];
    #[cfg(not(target_os = "windows"))]
    let candidates = [
        exe_dir.join("kofu"),
        exe_dir.join("kofu-tauri"),
        exe_dir.join("dist").join("kofu").join("kofu"),
        exe_dir
            .join("src-tauri")
            .join("target")
            .join("release")
            .join("kofu-tauri"),
    ];

    candidates.into_iter().find(|p| p.is_file())
}

fn main() -> ExitCode {
    let exe_dir = resolve_exe_dir();
    let _ = env::set_current_dir(&exe_dir);
    prepend_library_paths(&exe_dir);

    let has_cli_flag = env::args()
        .skip(1)
        .any(|a| matches!(a.as_str(), "--headless" | "--only-cli" | "--cli"));

    let target = find_target_binary(&exe_dir).or_else(|| {
        if has_cli_flag {
            #[cfg(target_os = "windows")]
            let cli_candidates = [exe_dir.join("kofu-cli.exe")];
            #[cfg(not(target_os = "windows"))]
            let cli_candidates = [exe_dir.join("kofu-cli")];
            cli_candidates.into_iter().find(|p| p.is_file())
        } else {
            None
        }
    });

    let Some(target) = target else {
        eprintln!(
            "Error ejecutando Kofu: no se encontró el binario nativo (kofu / kofu-tauri) en {}",
            exe_dir.display()
        );
        return ExitCode::FAILURE;
    };

    let mut cmd = Command::new(target);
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

#[cfg(test)]
mod tests {
    use super::find_target_binary;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_find_target_binary_priority_without_main_py() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "kofu_launcher_test_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();

        // Only main.py present -> must NOT fall back to main.py.
        fs::write(dir.join("main.py"), b"print(1)").unwrap();
        assert!(find_target_binary(&dir).is_none());

        #[cfg(target_os = "windows")]
        let (kofu, tauri) = ("kofu.exe", "kofu-tauri.exe");
        #[cfg(not(target_os = "windows"))]
        let (kofu, tauri) = ("kofu", "kofu-tauri");

        let release_tauri = dir
            .join("src-tauri")
            .join("target")
            .join("release")
            .join(tauri);
        fs::create_dir_all(release_tauri.parent().unwrap()).unwrap();
        fs::write(&release_tauri, b"bin").unwrap();
        assert_eq!(find_target_binary(&dir), Some(release_tauri));

        let dist_kofu = dir.join("dist").join("kofu").join(kofu);
        fs::create_dir_all(dist_kofu.parent().unwrap()).unwrap();
        fs::write(&dist_kofu, b"bin").unwrap();
        assert_eq!(find_target_binary(&dir), Some(dist_kofu));

        let direct_tauri = dir.join(tauri);
        fs::write(&direct_tauri, b"bin").unwrap();
        assert_eq!(find_target_binary(&dir), Some(direct_tauri));

        let direct_kofu = dir.join(kofu);
        fs::write(&direct_kofu, b"bin").unwrap();
        assert_eq!(find_target_binary(&dir), Some(direct_kofu));

        let _ = fs::remove_dir_all(&dir);
    }
}
