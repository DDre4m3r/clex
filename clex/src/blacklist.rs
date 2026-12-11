use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

use shared::{BlacklistRule, ClipboardSource};

use crate::config;

pub fn matching_names(candidates: Vec<ClipboardSource>, query: &str) -> Vec<String> {
    let query = query.to_lowercase();
    let mut names = BTreeMap::new();
    for candidate in candidates {
        let key = candidate.name.to_lowercase();
        if key.contains(&query) {
            names.entry(key).or_insert(candidate.name);
        }
    }
    names.into_values().collect()
}

pub fn add(directory: &Path, rules: Vec<BlacklistRule>) -> io::Result<usize> {
    edit(directory, |current| {
        let mut added = 0;
        for rule in rules {
            if !current.iter().any(|entry| same_rule(entry, &rule)) {
                current.push(rule);
                added += 1;
            }
        }
        added
    })
}

pub fn remove(directory: &Path, rule: &BlacklistRule) -> io::Result<bool> {
    edit(directory, |current| {
        let previous = current.len();
        current.retain(|entry| !same_rule(entry, rule));
        previous - current.len()
    })
    .map(|removed| removed != 0)
}

fn same_rule(left: &BlacklistRule, right: &BlacklistRule) -> bool {
    match (left, right) {
        (BlacklistRule::Name(left), BlacklistRule::Name(right)) => {
            left.to_lowercase() == right.to_lowercase()
        }
        (BlacklistRule::BundleId(left), BlacklistRule::BundleId(right)) => left == right,
        _ => false,
    }
}

fn edit(
    directory: &Path,
    update: impl FnOnce(&mut Vec<BlacklistRule>) -> usize,
) -> io::Result<usize> {
    fs::create_dir_all(directory)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("settings.lock"))?;
    lock.lock()?;
    let mut settings = config::load(directory)?;
    let changes = update(&mut settings.blacklist);
    if changes != 0 {
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut file, &settings)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(directory.join("settings.json"))
            .map_err(|error| error.error)?;
    }
    Ok(changes)
}

pub fn select(query: &str) -> io::Result<Vec<BlacklistRule>> {
    let names = matching_names(crate::platform::blacklist_candidates()?, query);
    let selected = match names.len() {
        0 => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no application or process matches",
            ));
        }
        1 => names,
        _ => inquire::MultiSelect::new("Выберите приложения для чёрного списка", names)
            .with_help_message("Space — отметить, Enter — подтвердить")
            .prompt_skippable()
            .map_err(io::Error::other)?
            .unwrap_or_default(),
    };
    Ok(selected.into_iter().map(BlacklistRule::Name).collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    #[test]
    fn blacklist_search_matches_substrings_and_deduplicates_names() {
        let sources = [
            "Visual Studio Code",
            "Code Runner",
            "code runner",
            "TextEdit",
        ]
        .into_iter()
        .map(|name| ClipboardSource {
            name: name.into(),
            bundle_id: None,
        })
        .collect::<Vec<_>>();
        let mut actual = matching_names(sources.clone(), "cOdE");
        actual.sort_by_key(|name| name.to_lowercase());
        assert_eq!(actual.len(), 2);
        assert_eq!(actual[0].to_lowercase(), "code runner");
        assert_eq!(actual[1], "Visual Studio Code");
        assert_eq!(matching_names(sources, "text"), ["TextEdit"]);
    }

    #[test]
    fn blacklist_config_round_trip_preserves_threshold_and_rule_kinds() {
        let directory = tempfile::tempdir().unwrap();
        let config_path = directory.path();
        std::fs::write(
            config_path.join("settings.json"),
            r#"{"threshold_bytes":2048}"#,
        )
        .unwrap();
        let name = BlacklistRule::Name("KeePassXC".into());
        let bundle = BlacklistRule::BundleId("com.example.exact".into());
        assert_eq!(
            add(config_path, vec![name.clone(), bundle.clone()]).unwrap(),
            2
        );
        assert_eq!(
            add(config_path, vec![BlacklistRule::Name("keepassxc".into())]).unwrap(),
            0
        );
        let settings = config::load(config_path).unwrap();
        assert_eq!(settings.threshold_bytes, 2048);
        assert_eq!(settings.blacklist, [name, bundle.clone()]);
        assert!(!remove(config_path, &BlacklistRule::BundleId("com.example".into())).unwrap());
        assert!(remove(config_path, &BlacklistRule::Name("keepassxc".into())).unwrap());
        assert_eq!(config::load(config_path).unwrap().blacklist, [bundle]);
    }

    #[test]
    fn blacklist_concurrent_additions_preserve_both_rules() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| add(path, vec![BlacklistRule::Name("first".into())]));
            let second = scope.spawn(|| add(path, vec![BlacklistRule::Name("second".into())]));
            assert_eq!(first.join().unwrap().unwrap(), 1);
            assert_eq!(second.join().unwrap().unwrap(), 1);
        });
        assert_eq!(config::load(path).unwrap().blacklist.len(), 2);
    }
}
