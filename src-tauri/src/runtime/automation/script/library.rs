//! The scripts a user can run: the built-in packages and the packages in the scripts folder,
//! plus which permissions the user has approved for each.

use std::path::{Path, PathBuf};

use std::collections::HashMap;

use crate::error::{AppError, Result};
use crate::models::ScriptSummary;
use crate::services::automation::script::manifest::{self, Manifest};
use crate::services::automation::script::permission::Permission;
use crate::util::{read_json, write_json};

const SCRIPTS_FOLDER: &str = "scripts";
const APPROVALS_FILE: &str = "automation-scripts.json";
const MANIFEST_FILE: &str = "manifest.json";
const SOURCE_FILE: &str = "main.js";

struct BuiltinScript {
    name: &'static str,
    manifest: &'static str,
    source: &'static str,
}

const BUILTINS: [BuiltinScript; 2] = [
    BuiltinScript {
        name: "auto-clicker",
        manifest: include_str!("../../../../scripts/auto-clicker/manifest.json"),
        source: include_str!("../../../../scripts/auto-clicker/main.js"),
    },
    BuiltinScript {
        name: "repeat-swipe",
        manifest: include_str!("../../../../scripts/repeat-swipe/manifest.json"),
        source: include_str!("../../../../scripts/repeat-swipe/main.js"),
    },
];

/// A script ready to run: its manifest and the source of `main.js`.
#[derive(Debug)]
pub struct ScriptPackage {
    pub manifest: Manifest,
    pub source: String,
    pub builtin: bool,
}

/// A folder that could not be loaded, as its name and what is wrong with it.
pub type BrokenPackage = (String, String);

pub struct Library {
    scripts_dir: PathBuf,
    approvals_file: PathBuf,
}

impl Library {
    pub fn new(app_data: &Path) -> Self {
        Self {
            scripts_dir: app_data.join(SCRIPTS_FOLDER),
            approvals_file: app_data.join(APPROVALS_FILE),
        }
    }

    /// The folder holding the user's script packages.
    pub fn folder(&self) -> &Path {
        &self.scripts_dir
    }

    /// Built-ins first, then the user's folders by name. A broken folder is listed with its
    /// error instead of failing the whole list.
    pub fn list(&self) -> Vec<std::result::Result<ScriptPackage, BrokenPackage>> {
        let builtins = BUILTINS.iter().map(|builtin| {
            load_builtin(builtin).map_err(|error| (builtin.name.to_string(), error.to_string()))
        });
        let user_scripts = self.user_folders().into_iter().map(|folder| {
            self.load_user_folder(&folder)
                .map_err(|error| (folder, error.to_string()))
        });
        builtins.chain(user_scripts).collect()
    }

    /// The scripts as the scripts page shows them, in [`Library::list`] order.
    pub fn summaries(&self) -> Vec<ScriptSummary> {
        self.list()
            .into_iter()
            .map(|entry| match entry {
                Ok(package) => self.summarize(package),
                Err((folder, error)) => broken_summary(folder, error),
            })
            .collect()
    }

    pub fn load(&self, name: &str) -> Result<ScriptPackage> {
        manifest::validate_name(name)?;
        if let Some(builtin) = BUILTINS.iter().find(|builtin| builtin.name == name) {
            return load_builtin(builtin);
        }
        if !self.scripts_dir.join(name).is_dir() {
            return Err(AppError::Invalid(format!("No script named \"{name}\"")));
        }
        self.load_user_folder(name)
    }

    /// Whether the user has approved every permission the script asks for.
    pub fn is_approved(&self, manifest: &Manifest) -> bool {
        let approved = self
            .read_approvals()
            .remove(&manifest.name)
            .unwrap_or_default();
        manifest
            .permissions
            .iter()
            .all(|permission| approved.contains(permission))
    }

    pub fn approve(&self, manifest: &Manifest) -> Result<()> {
        let mut approvals = self.read_approvals();
        approvals.insert(manifest.name.clone(), manifest.permissions.clone());
        write_json(&self.approvals_file, &approvals)
    }

    fn summarize(&self, package: ScriptPackage) -> ScriptSummary {
        let approved = self.is_approved(&package.manifest);
        let manifest = package.manifest;
        ScriptSummary {
            name: manifest.name,
            title: manifest.title,
            description: manifest.description,
            version: manifest.version,
            permissions: manifest.permissions,
            params: manifest.params,
            builtin: package.builtin,
            approved,
            resumable: manifest.resumable,
            error: None,
        }
    }

    fn read_approvals(&self) -> HashMap<String, Vec<Permission>> {
        // An unreadable file means nothing is approved; the user is asked again.
        read_json(&self.approvals_file)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn user_folders(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.scripts_dir) else {
            return Vec::new();
        };
        let mut folders: Vec<String> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        folders.sort();
        folders
    }

    fn load_user_folder(&self, folder: &str) -> Result<ScriptPackage> {
        if BUILTINS.iter().any(|builtin| builtin.name == folder) {
            return Err(AppError::Invalid(
                "This folder uses a built-in script's name".into(),
            ));
        }
        let dir = self.scripts_dir.join(folder);
        let manifest = manifest::parse(&read_package_file(&dir, MANIFEST_FILE)?)?;
        if manifest.name != folder {
            return Err(AppError::Invalid(format!(
                "The folder name must match the script name \"{}\"",
                manifest.name
            )));
        }
        let source = read_package_file(&dir, SOURCE_FILE)?;
        Ok(ScriptPackage {
            manifest,
            source,
            builtin: false,
        })
    }
}

fn broken_summary(folder: String, error: String) -> ScriptSummary {
    ScriptSummary {
        name: folder.clone(),
        title: folder,
        description: String::new(),
        version: String::new(),
        permissions: Vec::new(),
        params: Vec::new(),
        builtin: false,
        approved: false,
        resumable: false,
        error: Some(error),
    }
}

fn load_builtin(builtin: &BuiltinScript) -> Result<ScriptPackage> {
    Ok(ScriptPackage {
        manifest: manifest::parse(builtin.manifest)?,
        source: builtin.source.to_string(),
        builtin: true,
    })
}

fn read_package_file(dir: &Path, file: &str) -> Result<String> {
    std::fs::read_to_string(dir.join(file))
        .map_err(|error| AppError::Invalid(format!("Cannot read {file}: {error}")))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use serde_json::{json, Value};

    use super::*;
    use crate::runtime::automation::script::engine::{run_script, ScriptJob};
    use crate::runtime::automation::script::host::fake::FakeHost;
    use crate::runtime::automation::script::stop::StopToken;
    use crate::services::automation::script::manifest::resolve_params;

    const PHONE_MEMORY_BYTES: usize = 64 << 20;

    fn temp_app_data() -> PathBuf {
        std::env::temp_dir().join(format!("zesp-script-library-{}", uuid::Uuid::new_v4()))
    }

    fn manifest_json(name: &str, permissions: &str) -> String {
        format!(
            r#"{{"name":"{name}","title":"T","description":"D","version":"1.0.0",
                "permissions":{permissions},"params":[]}}"#
        )
    }

    fn write_package(app_data: &Path, folder: &str, manifest: Option<&str>, source: Option<&str>) {
        let dir = app_data.join("scripts").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(manifest) = manifest {
            std::fs::write(dir.join("manifest.json"), manifest).unwrap();
        }
        if let Some(source) = source {
            std::fs::write(dir.join("main.js"), source).unwrap();
        }
    }

    fn manifest_named(name: &str, permissions: &str) -> Manifest {
        manifest::parse(&manifest_json(name, permissions)).unwrap()
    }

    fn names(library: &Library) -> Vec<String> {
        library
            .list()
            .into_iter()
            .map(|entry| match entry {
                Ok(package) => package.manifest.name,
                Err((folder, _)) => format!("!{folder}"),
            })
            .collect()
    }

    #[test]
    fn lists_builtins_first_then_user_scripts() {
        let app_data = temp_app_data();
        write_package(
            &app_data,
            "zeta",
            Some(&manifest_json("zeta", "[]")),
            Some(""),
        );
        write_package(
            &app_data,
            "alpha",
            Some(&manifest_json("alpha", "[]")),
            Some(""),
        );

        let listed = names(&Library::new(&app_data));

        assert_eq!(listed, ["auto-clicker", "repeat-swipe", "alpha", "zeta"]);
        assert!(Library::new(&app_data).list()[0].as_ref().unwrap().builtin);
        assert!(!Library::new(&app_data).list()[2].as_ref().unwrap().builtin);
    }

    #[test]
    fn a_missing_scripts_folder_lists_only_builtins() {
        assert_eq!(names(&Library::new(&temp_app_data())).len(), BUILTINS.len());
    }

    #[test]
    fn broken_packages_are_listed_with_their_error() {
        let app_data = temp_app_data();
        write_package(&app_data, "bad-json", Some("{nope"), Some(""));
        write_package(
            &app_data,
            "no-source",
            Some(&manifest_json("no-source", "[]")),
            None,
        );
        write_package(
            &app_data,
            "renamed",
            Some(&manifest_json("other", "[]")),
            Some(""),
        );
        let library = Library::new(&app_data);

        let errors: Vec<(String, String)> = library
            .list()
            .into_iter()
            .filter_map(|entry| entry.err())
            .collect();

        let folders: Vec<&str> = errors.iter().map(|(folder, _)| folder.as_str()).collect();
        assert_eq!(folders, ["bad-json", "no-source", "renamed"]);
        assert!(errors[0].1.contains("Invalid manifest"), "{}", errors[0].1);
        assert!(errors[1].1.contains("main.js"), "{}", errors[1].1);
        assert!(errors[2].1.contains("folder name"), "{}", errors[2].1);
    }

    #[test]
    fn summaries_show_broken_packages_beside_working_ones() {
        let app_data = temp_app_data();
        write_package(&app_data, "bad-json", Some("{nope"), Some(""));
        write_package(
            &app_data,
            "mine",
            Some(&manifest_json("mine", r#"["input"]"#)),
            Some(""),
        );
        let library = Library::new(&app_data);
        library
            .approve(&manifest_named("mine", r#"["input"]"#))
            .unwrap();

        let summaries = library.summaries();

        assert_eq!(summaries.len(), BUILTINS.len() + 2);
        let broken = &summaries[BUILTINS.len()];
        assert_eq!(broken.name, "bad-json");
        assert_eq!(broken.title, "bad-json");
        assert!(!broken.approved);
        assert!(broken
            .error
            .as_deref()
            .unwrap()
            .contains("Invalid manifest"));
        let mine = &summaries[BUILTINS.len() + 1];
        assert_eq!(mine.title, "T");
        assert_eq!(mine.permissions, [Permission::Input]);
        assert!(mine.approved);
        assert!(!mine.builtin);
        assert_eq!(mine.error, None);
    }

    #[test]
    fn user_script_cannot_shadow_a_builtin() {
        let app_data = temp_app_data();
        write_package(
            &app_data,
            "auto-clicker",
            Some(&manifest_json("auto-clicker", "[]")),
            Some(""),
        );
        let library = Library::new(&app_data);

        let listed = library.list();

        let (folder, message) = listed[2].as_ref().unwrap_err();
        assert_eq!(folder, "auto-clicker");
        assert!(
            message.contains("uses a built-in script's name"),
            "{message}"
        );
        assert!(library.load("auto-clicker").unwrap().builtin);
    }

    #[test]
    fn loads_a_user_script_by_name() {
        let app_data = temp_app_data();
        write_package(
            &app_data,
            "mine",
            Some(&manifest_json("mine", "[]")),
            Some("log(1)"),
        );

        let package = Library::new(&app_data).load("mine").unwrap();

        assert_eq!(package.source, "log(1)");
        assert!(Library::new(&app_data).load("missing").is_err());
        assert!(Library::new(&app_data).load("../mine").is_err());
    }

    #[test]
    fn approval_covers_only_the_approved_permissions() {
        let library = Library::new(&temp_app_data());
        let input_only = manifest_named("mine", r#"["input"]"#);
        let input_and_apps = manifest_named("mine", r#"["input","apps"]"#);
        assert!(!library.is_approved(&input_only));

        library.approve(&input_only).unwrap();

        assert!(library.is_approved(&input_only));
        assert!(!library.is_approved(&input_and_apps));
        assert!(library.is_approved(&manifest_named("mine", "[]")));
        assert!(!library.is_approved(&manifest_named("other", r#"["input"]"#)));
    }

    #[test]
    fn builtins_parse_and_run_against_a_fake_host() {
        let library = Library::new(&temp_app_data());
        let cases = [
            (
                "auto-clicker",
                json!({ "intervalMs": 20, "count": 3 }),
                vec![(
                    "tap_burst",
                    json!({ "point": [540, 1200], "count": 3, "interval_ms": 20 }),
                )],
            ),
            (
                "repeat-swipe",
                json!({ "pauseMs": 0, "count": 3 }),
                vec![
                    (
                        "swipe",
                        json!({ "from": [540, 1600], "to": [540, 600], "ms": 300 }),
                    );
                    3
                ],
            ),
        ];

        for (name, given, expected) in cases {
            let host = run_builtin(&library, name, given, FakeHost::default());

            let calls: Vec<(String, Value)> = host.calls.borrow().clone();
            let expected: Vec<(String, Value)> = expected
                .into_iter()
                .map(|(op, args)| (op.to_string(), args))
                .collect();
            assert_eq!(calls, expected, "{name}");
            assert_eq!(host.store.borrow().get("done"), Some(&json!(0)), "{name}");
        }
    }

    #[test]
    fn auto_clicker_resumes_from_the_stored_count() {
        let host = FakeHost::default();
        host.store.borrow_mut().insert("done".into(), json!(7));

        let host = run_builtin(
            &Library::new(&temp_app_data()),
            "auto-clicker",
            json!({ "intervalMs": 20, "count": 10 }),
            host,
        );

        assert_eq!(burst_counts(&host), [3]);
    }

    #[test]
    fn auto_clicker_splits_a_large_count_into_bursts() {
        let host = run_builtin(
            &Library::new(&temp_app_data()),
            "auto-clicker",
            json!({ "intervalMs": 20, "count": 120 }),
            FakeHost::default(),
        );

        assert_eq!(burst_counts(&host), [50, 50, 20]);
    }

    #[test]
    fn auto_clicker_keeps_slow_bursts_short() {
        let host = run_builtin(
            &Library::new(&temp_app_data()),
            "auto-clicker",
            json!({ "intervalMs": 10000, "count": 3 }),
            FakeHost::default(),
        );

        assert_eq!(burst_counts(&host), [1, 1, 1]);
    }

    fn run_builtin(library: &Library, name: &str, given: Value, host: FakeHost) -> Rc<FakeHost> {
        let package = library.load(name).unwrap();
        let host = Rc::new(host);
        run_script(ScriptJob {
            source: &package.source,
            params: resolve_params(&package.manifest.params, &given).unwrap(),
            memory_bytes: PHONE_MEMORY_BYTES,
            deadline: None,
            stop: StopToken::default(),
            host: host.clone(),
        })
        .unwrap();
        host
    }

    fn burst_counts(host: &FakeHost) -> Vec<u64> {
        host.calls
            .borrow()
            .iter()
            .filter(|(op, _)| op == "tap_burst")
            .map(|(_, args)| args["count"].as_u64().unwrap())
            .collect()
    }
}
