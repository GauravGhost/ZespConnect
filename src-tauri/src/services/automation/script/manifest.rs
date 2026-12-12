//! The `manifest.json` of a script package, and the parameters a run is started with.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AppError, Result};
use crate::services::automation::script::permission::Permission;
use crate::services::automation::watchers::Watcher;

const MAX_NAME_LENGTH: usize = 64;
const MEMORY_MB_RANGE: RangeInclusive<u32> = 8..=512;
const ACTIONS_PER_MINUTE_RANGE: RangeInclusive<u32> = 1..=6000;
const WATCHERS_NEED_INPUT: &str =
    "Watchers tap the phone, so the manifest must declare the input permission";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub title: String,
    pub description: String,
    pub version: String,
    pub permissions: Vec<Permission>,
    pub params: Vec<Param>,
    #[serde(default)]
    pub resumable: bool,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub watchers: Vec<Watcher>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Param {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: ParamKind,
    pub default: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ParamKind {
    Number,
    Text,
    Boolean,
    Point,
    TextList,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Limits {
    pub memory_mb: u32,
    pub max_run_minutes: Option<u32>,
    pub actions_per_minute: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_mb: 64,
            max_run_minutes: None,
            actions_per_minute: 1200,
        }
    }
}

/// Script names become folder names, so they must match `^[a-z0-9][a-z0-9-]{0,63}$`.
pub fn validate_name(name: &str) -> Result<()> {
    let is_valid_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let starts_well = name.chars().next().is_some_and(|c| c != '-');
    if starts_well && name.len() <= MAX_NAME_LENGTH && name.chars().all(is_valid_char) {
        return Ok(());
    }
    Err(AppError::Invalid(format!(
        "Script name \"{name}\" must be 1-{MAX_NAME_LENGTH} characters of a-z, 0-9 and '-', not starting with '-'"
    )))
}

pub fn parse(json: &str) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_str(json)
        .map_err(|error| AppError::Invalid(format!("Invalid manifest: {error}")))?;
    manifest.validate()?;
    Ok(manifest)
}

impl Manifest {
    fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        self.validate_param_keys()?;
        self.limits.validate()?;
        self.validate_watchers()
    }

    fn validate_watchers(&self) -> Result<()> {
        if !self.watchers.is_empty() && !self.permissions.contains(&Permission::Input) {
            return Err(AppError::Invalid(WATCHERS_NEED_INPUT.into()));
        }
        self.watchers.iter().try_for_each(Watcher::validate)
    }

    fn validate_param_keys(&self) -> Result<()> {
        let mut seen = HashSet::new();
        match self.params.iter().find(|param| !seen.insert(&param.key)) {
            Some(duplicate) => Err(AppError::Invalid(format!(
                "Duplicate param key \"{}\"",
                duplicate.key
            ))),
            None => Ok(()),
        }
    }
}

impl Limits {
    fn validate(&self) -> Result<()> {
        if !MEMORY_MB_RANGE.contains(&self.memory_mb) {
            return Err(AppError::Invalid(format!(
                "limits.memoryMb must be {}-{}",
                MEMORY_MB_RANGE.start(),
                MEMORY_MB_RANGE.end()
            )));
        }
        if !ACTIONS_PER_MINUTE_RANGE.contains(&self.actions_per_minute) {
            return Err(AppError::Invalid(format!(
                "limits.actionsPerMinute must be {}-{}",
                ACTIONS_PER_MINUTE_RANGE.start(),
                ACTIONS_PER_MINUTE_RANGE.end()
            )));
        }
        Ok(())
    }
}

/// The values a run starts with: every declared param, defaults filled in, input checked.
pub fn resolve_params(params: &[Param], given: &Value) -> Result<Value> {
    let given = match given {
        Value::Null => &Map::new(),
        Value::Object(map) => map,
        _ => return Err(AppError::Invalid("Params must be an object".into())),
    };
    if let Some(unknown) = given
        .keys()
        .find(|key| !params.iter().any(|param| &param.key == *key))
    {
        return Err(AppError::Invalid(format!("Unknown param \"{unknown}\"")));
    }
    let mut resolved = Map::new();
    for param in params {
        let value = match given.get(&param.key) {
            Some(value) => {
                param.check(value)?;
                value.clone()
            }
            None => param.default.clone(),
        };
        resolved.insert(param.key.clone(), value);
    }
    Ok(Value::Object(resolved))
}

impl Param {
    fn check(&self, value: &Value) -> Result<()> {
        let matches_type = match self.kind {
            ParamKind::Number => value.as_f64().is_some(),
            ParamKind::Text => value.is_string(),
            ParamKind::Boolean => value.is_boolean(),
            ParamKind::Point => is_point(value),
            ParamKind::TextList => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
        };
        if !matches_type {
            return Err(self.invalid(format!("expected {}", self.kind.describe())));
        }
        if self.kind == ParamKind::Number && !is_whole_number(value) {
            return Err(self.invalid("must be a whole number".into()));
        }
        self.check_range(value)
    }

    fn check_range(&self, value: &Value) -> Result<()> {
        let Some(number) = value.as_f64() else {
            return Ok(());
        };
        if self.min.is_some_and(|min| number < min) {
            return Err(self.invalid(format!("must be at least {}", self.min.unwrap_or_default())));
        }
        if self.max.is_some_and(|max| number > max) {
            return Err(self.invalid(format!("must be at most {}", self.max.unwrap_or_default())));
        }
        Ok(())
    }

    fn invalid(&self, reason: String) -> AppError {
        AppError::Invalid(format!("{}: {reason}", self.label))
    }
}

impl ParamKind {
    fn describe(self) -> &'static str {
        match self {
            ParamKind::Number => "a number",
            ParamKind::Text => "text",
            ParamKind::Boolean => "true or false",
            ParamKind::Point => "a point [x, y] with whole numbers of 0 or more",
            ParamKind::TextList => "a list of text",
        }
    }
}

fn is_whole_number(value: &Value) -> bool {
    value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

fn is_point(value: &Value) -> bool {
    let is_coordinate = |item: &Value| {
        item.as_i64()
            .is_some_and(|n| (0..=i64::from(i32::MAX)).contains(&n))
    };
    value
        .as_array()
        .is_some_and(|items| items.len() == 2 && items.iter().all(is_coordinate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FULL: &str = r#"{
        "name": "auto-clicker", "title": "Auto clicker", "description": "Taps a point",
        "version": "1.0.0", "permissions": ["input", "observe"],
        "params": [{"key": "interval", "label": "Interval", "type": "number", "default": 100, "min": 16, "max": 5000}],
        "resumable": true,
        "limits": {"memoryMb": 128, "maxRunMinutes": 30, "actionsPerMinute": 600},
        "watchers": [{"name": "rating", "when": {"text": "Rate us"}}]
    }"#;

    fn manifest_with(extra: &str) -> String {
        format!(
            r#"{{"name":"x","title":"X","description":"d","version":"1","permissions":[],"params":[]{extra}}}"#
        )
    }

    fn param(key: &str, kind: ParamKind, default: Value) -> Param {
        Param {
            key: key.into(),
            label: key.to_uppercase(),
            kind,
            default,
            min: None,
            max: None,
        }
    }

    #[test]
    fn parses_a_full_manifest() {
        let manifest = parse(FULL).unwrap();
        assert_eq!(manifest.name, "auto-clicker");
        assert_eq!(
            manifest.permissions,
            [Permission::Input, Permission::Observe]
        );
        assert_eq!(manifest.params[0].kind, ParamKind::Number);
        assert_eq!(manifest.params[0].min, Some(16.0));
        assert!(manifest.resumable);
        assert_eq!(manifest.limits.memory_mb, 128);
        assert_eq!(manifest.limits.max_run_minutes, Some(30));
        assert_eq!(manifest.limits.actions_per_minute, 600);
        assert_eq!(manifest.watchers[0].name, "rating");
    }

    #[test]
    fn defaults_optional_fields() {
        let manifest = parse(&manifest_with("")).unwrap();
        assert!(!manifest.resumable);
        assert_eq!(manifest.limits.memory_mb, 64);
        assert_eq!(manifest.limits.max_run_minutes, None);
        assert_eq!(manifest.limits.actions_per_minute, 1200);
        assert!(manifest.watchers.is_empty());
    }

    #[test]
    fn rejects_bad_names() {
        for name in ["../x", "Auto", "", &"a".repeat(65), "-a"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name("auto-clicker").is_ok());
        assert!(validate_name(&"a".repeat(64)).is_ok());
        let bad = manifest_with("").replace(r#""name":"x""#, r#""name":"../x""#);
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(parse(&manifest_with(r#","surprise":1"#)).is_err());
    }

    #[test]
    fn rejects_duplicate_param_keys() {
        let params = r#"{"key":"a","label":"A","type":"text","default":""}"#;
        let json = manifest_with("").replace(
            r#""params":[]"#,
            &format!(r#""params":[{params},{params}]"#),
        );
        let error = parse(&json).unwrap_err().to_string();
        assert_eq!(error, r#"Duplicate param key "a""#);
    }

    #[test]
    fn rejects_invalid_watchers() {
        let json = manifest_with(r#","watchers":[{"name":"w","when":{"textMatches":"("}}]"#)
            .replace(r#""permissions":[]"#, r#""permissions":["input"]"#);
        let error = parse(&json).unwrap_err().to_string();
        assert_ne!(error, WATCHERS_NEED_INPUT);
    }

    #[test]
    fn watchers_require_the_input_permission() {
        let watchers = r#","watchers":[{"name":"w","when":{"text":"OK"}}]"#;

        let error = parse(&manifest_with(watchers)).unwrap_err().to_string();
        assert_eq!(error, WATCHERS_NEED_INPUT);

        let with_input =
            manifest_with(watchers).replace(r#""permissions":[]"#, r#""permissions":["input"]"#);
        assert!(parse(&with_input).is_ok());
    }

    #[test]
    fn rejects_limits_out_of_range() {
        for limits in [
            r#"{"memoryMb":4}"#,
            r#"{"memoryMb":513}"#,
            r#"{"actionsPerMinute":0}"#,
            r#"{"actionsPerMinute":6001}"#,
        ] {
            let json = manifest_with(&format!(r#","limits":{limits}"#));
            assert!(parse(&json).is_err(), "{limits}");
        }
    }

    #[test]
    fn fills_defaults() {
        let params = [
            param("interval", ParamKind::Number, json!(100)),
            param("spot", ParamKind::Point, json!([1, 2])),
        ];
        let resolved = resolve_params(&params, &json!({"interval": 50})).unwrap();
        assert_eq!(resolved, json!({"interval": 50, "spot": [1, 2]}));
        assert_eq!(
            resolve_params(&params, &Value::Null).unwrap(),
            json!({"interval": 100, "spot": [1, 2]})
        );
    }

    #[test]
    fn rejects_unknown_param() {
        let params = [param("a", ParamKind::Text, json!(""))];
        assert!(resolve_params(&params, &json!({"b": 1})).is_err());
        assert!(resolve_params(&params, &json!([1])).is_err());
    }

    #[test]
    fn rejects_wrong_types() {
        let cases = [
            (ParamKind::Number, json!("x")),
            (ParamKind::Text, json!(1)),
            (ParamKind::Boolean, json!("true")),
            (ParamKind::Point, json!([1])),
            (ParamKind::Point, json!([-1, 5])),
            (ParamKind::Point, json!([1.5, 5])),
            (ParamKind::Point, json!("540,1200")),
            (ParamKind::TextList, json!([1, "a"])),
            (ParamKind::TextList, json!("a")),
        ];
        for (kind, value) in cases {
            let params = [param("p", kind, Value::Null)];
            let error = resolve_params(&params, &json!({"p": value}))
                .unwrap_err()
                .to_string();
            assert!(error.contains("P"), "{kind:?} {value}: {error}");
        }
    }

    #[test]
    fn accepts_matching_types() {
        let params = [
            param("n", ParamKind::Number, Value::Null),
            param("t", ParamKind::Text, Value::Null),
            param("b", ParamKind::Boolean, Value::Null),
            param("p", ParamKind::Point, Value::Null),
            param("l", ParamKind::TextList, Value::Null),
        ];
        let given = json!({"n": 15, "t": "a", "b": false, "p": [0, 9], "l": ["a", "b"]});
        assert_eq!(resolve_params(&params, &given).unwrap(), given);
    }

    #[test]
    fn rejects_fractional_numbers() {
        let mut interval = param("interval", ParamKind::Number, json!(100));
        interval.label = "Interval".into();
        let params = [interval];

        let error = resolve_params(&params, &json!({"interval": 1.5}))
            .unwrap_err()
            .to_string();

        assert_eq!(error, "Interval: must be a whole number");
        assert!(resolve_params(&params, &json!({"interval": 2.0})).is_ok());
    }

    #[test]
    fn enforces_min_and_max() {
        let mut interval = param("interval", ParamKind::Number, json!(100));
        interval.label = "Interval".into();
        interval.min = Some(16.0);
        interval.max = Some(5000.0);
        let params = [interval];

        let too_low = resolve_params(&params, &json!({"interval": 5}))
            .unwrap_err()
            .to_string();
        assert!(too_low.contains("Interval"), "{too_low}");
        assert!(resolve_params(&params, &json!({"interval": 5001})).is_err());
        assert!(resolve_params(&params, &json!({"interval": 16})).is_ok());
        assert!(resolve_params(&params, &json!({"interval": 5000})).is_ok());
    }
}
