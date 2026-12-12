//! Watchers handle pop-ups (rating prompts, "app isn't responding", permission dialogs) on every
//! settled screen before a run continues, which keeps long runs from derailing.

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::services::automation::selector::Selector;
use crate::services::automation::tree::Screen;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Watcher {
    pub name: String,
    pub when: Selector,
    #[serde(default)]
    pub then: Response,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    /// Tap what `when` matched.
    #[default]
    TapMatch,
    Tap {
        target: Selector,
    },
    Back,
}

impl Watcher {
    pub fn validate(&self) -> Result<()> {
        self.when.validate()?;
        if let Response::Tap { target } = &self.then {
            target.validate()?;
        }
        Ok(())
    }
}

/// The first watcher whose selector matches the screen, with the matched node.
pub fn due<'a>(watchers: &'a [Watcher], screen: &Screen) -> Option<(&'a Watcher, usize)> {
    watchers.iter().find_map(|watcher| {
        let node = watcher.when.first(screen).ok().flatten()?;
        Some((watcher, node))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::automation::tree::tests::settings;

    fn watcher(name: &str, text: &str) -> Watcher {
        Watcher {
            name: name.into(),
            when: Selector::text(text),
            then: Response::TapMatch,
        }
    }

    #[test]
    fn the_first_matching_watcher_is_due() {
        let screen = Screen::new(settings());
        let watchers = [watcher("rating", "Rate us"), watcher("dark", "Dark theme")];
        let (due, node) = due(&watchers, &screen).unwrap();
        assert_eq!(due.name, "dark");
        assert_eq!(screen.item_of(node).unwrap().label, "Dark theme");

        assert!(super::due(&watchers[..1], &screen).is_none());
    }

    #[test]
    fn parses_responses() {
        let back: Watcher = serde_json::from_str(
            r#"{"name":"anr","when":{"text":"Close app"},"then":{"do":"back"}}"#,
        )
        .unwrap();
        assert_eq!(back.then, Response::Back);
        let default: Watcher =
            serde_json::from_str(r#"{"name":"later","when":{"text":"Not now"}}"#).unwrap();
        assert_eq!(default.then, Response::TapMatch);
    }
}
