use std::{
    env, fs,
    path::{Path, PathBuf},
};

use shared::ClipboardSource;

pub(super) fn installed() -> Vec<ClipboardSource> {
    let mut directories = Vec::new();
    if let Some(user) = directories::BaseDirs::new() {
        directories.push(user.data_dir().to_owned());
    }
    directories.extend(env::split_paths(
        &env::var_os("XDG_DATA_DIRS")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into()),
    ));
    let mut apps = Vec::new();
    for directory in directories {
        collect(&directory.join("applications"), &mut apps);
    }
    apps
}

fn collect(root: &Path, apps: &mut Vec<ClipboardSource>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(std::ffi::OsStr::to_str) == Some("desktop") {
            if let Ok(document) = fs::read_to_string(path)
                && let Some(name) = executable(&document)
            {
                apps.push(ClipboardSource {
                    name,
                    bundle_id: None,
                });
            }
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect(&path, apps);
        }
    }
}

fn executable(document: &str) -> Option<String> {
    let lines = document
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['));
    let (mut try_exec, mut command, mut application) = (None, None, false);
    for line in lines {
        match line
            .split_once('=')
            .map(|(key, value)| (key.trim(), value.trim()))
        {
            Some(("TryExec", value)) => try_exec = Some(value.replace(r"\s", " ")),
            Some(("Exec", value)) => command = Some(value),
            Some(("Type", "Application")) => application = true,
            Some(("Hidden", "true")) => return None,
            _ => {}
        }
    }
    if !application {
        return None;
    }
    let program = try_exec.or_else(|| {
        let command = shlex::split(command?)?;
        let first = command.first()?;
        if first == "env" {
            command
                .iter()
                .skip(1)
                .find(|arg| !arg.contains('=') && !arg.starts_with('-'))
                .cloned()
        } else {
            Some(first.clone())
        }
    })?;
    PathBuf::from(program)
        .file_name()?
        .to_str()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blacklist_installed_candidates_use_executable_names() {
        assert_eq!(
            executable(
                "[Desktop Entry]\nType=Application\nName=Display Name\nExec=env FOO=bar \"/opt/app/My Program\" %U\n[Desktop Action test]\nExec=other"
            ),
            Some("My Program".into())
        );
        assert_eq!(
            executable(
                "[Desktop Entry]\nType=Application\nTryExec=/usr/bin/real-program\nExec=wrapper %f"
            ),
            Some("real-program".into())
        );
        assert_eq!(
            executable("[Desktop Entry]\nType=Application\nExec=hidden\nHidden=true"),
            None
        );
    }
}
