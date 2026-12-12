//! Selectors: plain objects that people and LLMs can both read, such as `{ "text": "Like" }` or
//! `{ "role": "button", "near": { "text": "Pass" } }`. They match visible nodes of a [`Screen`].

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::services::automation::tree::{self, center, Screen};

const REGEX_SIZE_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Selector {
    /// The whole text or description, ignoring case and surrounding spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_contains: Option<String>,
    /// A regular expression over the text or description; `(?i)` ignores case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_matches: Option<String>,
    /// The full resource id or the part after `:id/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    /// A role as the compact tree shows it: button, field, switch, list, text...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Only nodes inside a node matching this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<Box<Selector>>,
    /// Matches ordered by distance from the first node matching this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<Box<Selector>>,
    /// Which match to use, from 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
}

impl Selector {
    pub fn text(text: &str) -> Self {
        Selector {
            text: Some(text.into()),
            ..Selector::default()
        }
    }

    /// Fails on an invalid regular expression, so mistakes show up when a selector is given.
    pub fn validate(&self) -> Result<()> {
        self.compile().map(|_| ())
    }

    /// Matching visible nodes, in screen order (or by distance with `near`).
    pub fn resolve(&self, screen: &Screen) -> Result<Vec<usize>> {
        let compiled = self.compile()?;
        compiled.resolve(screen)
    }

    /// The first match, honouring `index`.
    pub fn first(&self, screen: &Screen) -> Result<Option<usize>> {
        Ok(self
            .resolve(screen)?
            .into_iter()
            .nth(self.index.unwrap_or(0)))
    }

    fn compile(&self) -> Result<Compiled<'_>> {
        let pattern = match &self.text_matches {
            Some(pattern) => Some(
                RegexBuilder::new(pattern)
                    .size_limit(REGEX_SIZE_LIMIT)
                    .build()
                    .map_err(|error| AppError::Invalid(format!("textMatches: {error}")))?,
            ),
            None => None,
        };
        Ok(Compiled {
            selector: self,
            pattern,
            within: self
                .within
                .as_deref()
                .map(Selector::compile)
                .transpose()?
                .map(Box::new),
            near: self
                .near
                .as_deref()
                .map(Selector::compile)
                .transpose()?
                .map(Box::new),
        })
    }

    /// The text this selector looks for, used to suggest a near miss.
    fn wanted_text(&self) -> Option<&str> {
        self.text
            .as_deref()
            .or(self.text_contains.as_deref())
            .or(self.desc.as_deref())
    }
}

struct Compiled<'a> {
    selector: &'a Selector,
    pattern: Option<Regex>,
    within: Option<Box<Compiled<'a>>>,
    near: Option<Box<Compiled<'a>>>,
}

impl Compiled<'_> {
    fn resolve(&self, screen: &Screen) -> Result<Vec<usize>> {
        let containers = match &self.within {
            Some(within) => Some(within.resolve(screen)?),
            None => None,
        };
        let mut matches: Vec<usize> = (0..screen.nodes.len())
            .filter(|&i| self.matches(screen, i))
            .filter(|&i| {
                containers
                    .as_ref()
                    .is_none_or(|containers| has_ancestor_in(screen, i, containers))
            })
            .collect();

        if let Some(near) = &self.near {
            let Some(anchor) = near.resolve(screen)?.first().copied() else {
                return Ok(Vec::new());
            };
            let from = center(screen.nodes[anchor].node.bounds);
            matches.retain(|&i| i != anchor);
            matches.sort_by_key(|&i| {
                let [x, y] = center(screen.nodes[i].node.bounds);
                (i64::from(x - from[0])).pow(2) + (i64::from(y - from[1])).pow(2)
            });
        }
        Ok(matches)
    }

    fn matches(&self, screen: &Screen, index: usize) -> bool {
        let flat = &screen.nodes[index];
        if !screen.included(flat.window) || !screen.visible(index) {
            return false;
        }
        let node = &flat.node;
        let selector = self.selector;
        // An unlabelled control is matched by the text it took from the views inside it.
        let label = screen
            .item_of(index)
            .filter(|item| item.node == index)
            .map(|item| item.label.as_str())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| tree::own_label(node));
        let texts = [node.text.trim(), node.desc.trim(), label];

        if let Some(text) = &selector.text {
            if !texts.iter().any(|t| t.eq_ignore_ascii_case(text.trim())) {
                return false;
            }
        }
        if let Some(part) = &selector.text_contains {
            let part = part.to_lowercase();
            if !texts.iter().any(|t| t.to_lowercase().contains(&part)) {
                return false;
            }
        }
        if let Some(pattern) = &self.pattern {
            if !texts.iter().any(|t| !t.is_empty() && pattern.is_match(t)) {
                return false;
            }
        }
        if let Some(desc) = &selector.desc {
            if !node.desc.trim().eq_ignore_ascii_case(desc.trim()) {
                return false;
            }
        }
        if let Some(id) = &selector.id {
            if node.resource_id != *id && tree::short_id(&node.resource_id) != id {
                return false;
            }
        }
        if let Some(role) = &selector.role {
            if tree::role(node) != role {
                return false;
            }
        }
        true
    }
}

fn has_ancestor_in(screen: &Screen, index: usize, containers: &[usize]) -> bool {
    let mut ancestor = screen.nodes[index].parent;
    while let Some(a) = ancestor {
        if containers.contains(&a) {
            return true;
        }
        ancestor = screen.nodes[a].parent;
    }
    false
}

/// A compact-tree line for the element whose label best resembles what `selector` wanted, to put
/// in a `not_found` error.
pub fn closest(selector: &Selector, screen: &Screen) -> Option<String> {
    let wanted = selector.wanted_text()?.to_lowercase();
    let words: Vec<&str> = wanted.split_whitespace().filter(|w| w.len() >= 3).collect();
    screen
        .items
        .iter()
        .filter(|item| !item.label.is_empty())
        .max_by_key(|item| {
            let label = item.label.to_lowercase();
            if label.contains(&wanted) || wanted.contains(&label) {
                usize::MAX
            } else {
                words.iter().filter(|w| label.contains(*w)).count()
            }
        })
        .filter(|item| {
            let label = item.label.to_lowercase();
            label.contains(&wanted)
                || wanted.contains(&label)
                || words.iter().any(|w| label.contains(w))
        })
        .map(|item| item.line(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::automation::tree::tests::settings;

    fn screen() -> Screen {
        Screen::new(settings())
    }

    fn labels(screen: &Screen, selector: &Selector) -> Vec<String> {
        selector
            .resolve(screen)
            .unwrap()
            .into_iter()
            .map(|i| {
                let node = &screen.nodes[i].node;
                tree::own_label(node).to_string()
                    + &format!("#{}", tree::short_id(&node.resource_id))
            })
            .collect()
    }

    fn parse(json: &str) -> Selector {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn matches_text_ignoring_case_and_hoisted_labels() {
        let screen = screen();
        assert_eq!(
            labels(&screen, &Selector::text("dark THEME")),
            vec!["#", "Dark theme#title"]
        );
        let button = parse(r#"{"role":"button","text":"Dark theme"}"#);
        assert_eq!(
            labels(&screen, &button),
            vec!["#"],
            "the row, through its hoisted label"
        );
    }

    #[test]
    fn skips_scrolled_out_and_bar_nodes() {
        let screen = screen();
        assert!(Selector::text("Storage")
            .resolve(&screen)
            .unwrap()
            .is_empty());
        assert!(Selector::text("14:35").resolve(&screen).unwrap().is_empty());
    }

    #[test]
    fn matches_ids_roles_patterns_and_containers() {
        let screen = screen();
        assert_eq!(
            labels(&screen, &parse(r#"{"id":"switch_widget"}"#)),
            vec!["#switch_widget"]
        );
        assert_eq!(
            labels(
                &screen,
                &parse(r#"{"textMatches":"(?i)^connected","role":"text"}"#)
            ),
            vec!["Connected devices#title"]
        );
        let inside = parse(r#"{"within":{"id":"main_content"},"id":"summary"}"#);
        assert_eq!(labels(&screen, &inside).len(), 2);
        assert!(
            parse(r#"{"within":{"id":"search_action_bar"},"id":"summary"}"#)
                .resolve(&screen)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn near_orders_by_distance_and_index_picks_one() {
        let screen = screen();
        let near = parse(r#"{"id":"title","near":{"text":"Bluetooth, pairing"}}"#);
        assert_eq!(labels(&screen, &near)[0], "Connected devices#title");
        let second = parse(r#"{"id":"title","index":1}"#);
        let index = second.first(&screen).unwrap().unwrap();
        assert_eq!(screen.nodes[index].node.text, "Connected devices");
    }

    #[test]
    fn rejects_bad_patterns_and_unknown_fields() {
        assert!(parse(r#"{"textMatches":"("}"#).validate().is_err());
        assert!(serde_json::from_str::<Selector>(r#"{"txt":"x"}"#).is_err());
    }

    #[test]
    fn suggests_the_closest_element() {
        let screen = screen();
        assert_eq!(
            closest(&Selector::text("Bluetooth"), &screen).unwrap(),
            "@e4 button \"Connected devices, Bluetooth, pairing\""
        );
        assert!(closest(&Selector::text("Airplane"), &screen).is_none());
    }
}
