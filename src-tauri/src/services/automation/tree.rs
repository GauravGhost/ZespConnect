//! The compact screen model. Raw agent nodes become a short text tree with `@eN` refs. A ref keeps
//! its number across reads while the element is clearly the same one, and changes between two
//! reads render as a small diff, so an AI agent rarely needs a full snapshot.

use std::fmt::Write;

use crate::services::automation::protocol::{flag, Node, Tree};

const TYPE_APPLICATION: i32 = 1;
const TYPE_INPUT_METHOD: i32 = 2;
const TYPE_SYSTEM: i32 = 3;
/// System windows no taller (or no wider) than 1/8 of the screen are the status and navigation bars.
const BAR_FRACTION: i32 = 8;
const MAX_LABEL_CHARS: usize = 80;
const MAX_HOISTED: usize = 3;
/// About 8 dp on a typical phone: an element that moved less than this is still the same element.
const NEAR_PX: i32 = 24;
/// A diff that touches more than this share of the elements is a new screen.
const NEW_SCREEN_SHARE: f32 = 0.6;
const INTERACTIVE: u32 =
    flag::CLICKABLE | flag::LONG_CLICKABLE | flag::EDITABLE | flag::CHECKABLE | flag::SCROLLABLE;
/// Controls that take the text of plain views inside them as their label. Not scrollables: a
/// list's texts are its content.
const LABELLED_BY_CHILDREN: u32 =
    flag::CLICKABLE | flag::LONG_CLICKABLE | flag::EDITABLE | flag::CHECKABLE;
/// Flags whose change shows up in a diff.
const STATE: u32 = flag::CHECKED | flag::SELECTED | flag::ENABLED | flag::FOCUSED;

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub kind: i32,
    pub active: bool,
    pub package: String,
    bounds: [i32; 4],
}

#[derive(Debug, Clone)]
pub struct FlatNode {
    pub window: usize,
    pub parent: Option<usize>,
    pub node: Node,
}

/// One element of the compact tree.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub reference: u32,
    /// Index of its node in [`Screen::nodes`].
    pub node: usize,
    pub depth: usize,
    pub role: &'static str,
    /// Own text or description, or for an unlabelled control the text of the views inside it.
    pub label: String,
    /// What a text field holds.
    pub value: Option<String>,
    /// The resource id after `:id/`.
    pub id: String,
    pub flags: u32,
    pub bounds: [i32; 4],
    /// Elements of a scrollable container that are scrolled out of view.
    pub more_above: u32,
    pub more_below: u32,
}

impl Item {
    pub fn center(&self) -> [i32; 2] {
        center(self.bounds)
    }

    fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    /// `@e4 switch "Dark theme" on`, with `[l,t,r,b]` added when `bounds` is set.
    pub fn line(&self, bounds: bool) -> String {
        let mut line = format!("@e{} {}", self.reference, self.role);
        if !self.label.is_empty() {
            let _ = write!(line, " {}", quote(&self.label));
        } else if !self.id.is_empty() {
            let _ = write!(line, " #{}", self.id);
        }
        if self.has(flag::CHECKABLE) {
            line.push_str(if self.has(flag::CHECKED) {
                " on"
            } else {
                " off"
            });
        }
        if self.has(flag::SELECTED) {
            line.push_str(" selected");
        }
        if self.has(flag::EDITABLE) && self.has(flag::FOCUSED) {
            line.push_str(" focused");
        }
        if !self.has(flag::ENABLED) {
            line.push_str(" disabled");
        }
        if self.has(flag::SCROLLABLE) {
            line.push_str(" scrollable");
        }
        if let Some(value) = &self.value {
            let _ = write!(line, " {}", quote(value));
        }
        if bounds {
            let [l, t, r, b] = self.bounds;
            let _ = write!(line, " [{l},{t},{r},{b}]");
        }
        line
    }

    fn same_element(&self, other: &Item) -> bool {
        self.role == other.role && self.label == other.label && self.id == other.id
    }

    fn changed_from(&self, before: &Item) -> bool {
        self.label != before.label
            || self.value != before.value
            || self.flags & STATE != before.flags & STATE
    }
}

/// One read of the screen: every node, for selectors, plus the compact items built from them.
#[derive(Debug, Clone)]
pub struct Screen {
    pub windows: Vec<WindowInfo>,
    pub nodes: Vec<FlatNode>,
    pub items: Vec<Item>,
    pub keyboard: bool,
    pub truncated: bool,
    pub size: [i32; 2],
    /// For every node, the item it is or belongs to (hoisted text).
    owner: Vec<Option<usize>>,
    next_reference: u32,
}

impl Screen {
    pub fn new(tree: Tree) -> Self {
        let mut screen = Screen {
            windows: Vec::new(),
            nodes: Vec::new(),
            items: Vec::new(),
            keyboard: false,
            truncated: tree.truncated,
            size: [0, 0],
            owner: Vec::new(),
            next_reference: 1,
        };
        screen.flatten(tree);
        screen.owner = vec![None; screen.nodes.len()];
        for window in 0..screen.windows.len() {
            match screen.windows[window].kind {
                TYPE_INPUT_METHOD => screen.keyboard |= screen.any_visible(window),
                _ if screen.included(window) => screen.build_items(window),
                _ => {}
            }
        }
        for item in &mut screen.items {
            item.reference = screen.next_reference;
            screen.next_reference += 1;
        }
        screen
    }

    fn flatten(&mut self, tree: Tree) {
        for (window, raw) in tree.windows.into_iter().enumerate() {
            let root = raw.nodes.first();
            let bounds = root.map(|node| node.bounds).unwrap_or_default();
            self.size[0] = self.size[0].max(bounds[2]);
            self.size[1] = self.size[1].max(bounds[3]);
            self.windows.push(WindowInfo {
                kind: raw.kind,
                active: raw.active,
                package: root.map(|node| node.package.clone()).unwrap_or_default(),
                bounds,
            });
            // Ancestors of the current node, by depth.
            let mut path: Vec<usize> = Vec::new();
            for node in raw.nodes {
                path.truncate(node.depth as usize);
                let parent = path.last().copied();
                path.push(self.nodes.len());
                self.nodes.push(FlatNode {
                    window,
                    parent,
                    node,
                });
            }
        }
    }

    /// App windows and system dialogs; the keyboard, bars and overlays are left out.
    pub fn included(&self, window: usize) -> bool {
        let info = &self.windows[window];
        match info.kind {
            TYPE_APPLICATION => true,
            TYPE_SYSTEM => {
                let [l, t, r, b] = info.bounds;
                (b - t) * BAR_FRACTION > self.size[1] && (r - l) * BAR_FRACTION > self.size[0]
            }
            _ => false,
        }
    }

    pub fn visible(&self, index: usize) -> bool {
        let node = &self.nodes[index].node;
        let [l, t, r, b] = node.bounds;
        node.has(flag::VISIBLE) && r > l && b > t && r > 0 && b > 0
    }

    fn any_visible(&self, window: usize) -> bool {
        (0..self.nodes.len()).any(|i| self.nodes[i].window == window && self.visible(i))
    }

    /// The package of the app in front.
    pub fn app(&self) -> &str {
        let apps = || (0..self.windows.len()).filter(|&w| self.windows[w].kind == TYPE_APPLICATION);
        apps()
            .find(|&w| self.windows[w].active)
            .or_else(|| apps().next())
            .map(|w| self.windows[w].package.as_str())
            .unwrap_or("")
    }

    /// The item a node is or belongs to, or failing that its nearest item ancestor.
    pub fn item_of(&self, node: usize) -> Option<&Item> {
        let mut current = Some(node);
        while let Some(index) = current {
            if let Some(item) = self.owner[index] {
                return Some(&self.items[item]);
            }
            current = self.nodes[index].parent;
        }
        None
    }

    pub fn item(&self, reference: u32) -> Option<&Item> {
        self.items.iter().find(|item| item.reference == reference)
    }

    /// End of the subtree rooted at `index` (exclusive).
    fn subtree_end(&self, index: usize) -> usize {
        let depth = self.nodes[index].node.depth;
        let window = self.nodes[index].window;
        let mut end = index + 1;
        while end < self.nodes.len()
            && self.nodes[end].window == window
            && self.nodes[end].node.depth > depth
        {
            end += 1;
        }
        end
    }

    fn build_items(&mut self, window: usize) {
        let mut index = self
            .nodes
            .iter()
            .position(|node| node.window == window)
            .unwrap_or(self.nodes.len());
        while index < self.nodes.len() && self.nodes[index].window == window {
            if self.owner[index].is_some() {
                index += 1;
                continue;
            }
            let node = &self.nodes[index].node;
            let interactive = node.flags & INTERACTIVE != 0;
            if !interactive && own_label(node).is_empty() {
                index += 1;
                continue;
            }
            if !self.visible(index) {
                self.count_hidden(index);
                index = self.subtree_end(index);
                continue;
            }
            self.push_item(index);
            index += 1;
        }
    }

    /// A scrolled-out element shows up only as a count on its scrollable container.
    fn count_hidden(&mut self, index: usize) {
        let top = self.nodes[index].node.bounds[1];
        let mut ancestor = self.nodes[index].parent;
        while let Some(a) = ancestor {
            if let Some(item) = self.owner[a] {
                let item = &mut self.items[item];
                if item.has(flag::SCROLLABLE) {
                    if top < item.bounds[1] {
                        item.more_above += 1;
                    } else {
                        item.more_below += 1;
                    }
                    return;
                }
            }
            ancestor = self.nodes[a].parent;
        }
    }

    fn push_item(&mut self, index: usize) {
        let node = &self.nodes[index].node;
        let editable = node.has(flag::EDITABLE);
        let labelled_by_children = node.flags & LABELLED_BY_CHILDREN != 0;
        let role = role(node);
        let id = short_id(&node.resource_id).to_string();
        let mut label = if editable {
            node.desc.clone()
        } else {
            own_label(node).to_string()
        };
        let value = editable.then(|| {
            if node.has(flag::PASSWORD) && !node.text.is_empty() {
                "•••".to_string()
            } else {
                node.text.clone()
            }
        });
        let (flags, bounds) = (node.flags, node.bounds);

        let item = self.items.len();
        if labelled_by_children && label.is_empty() {
            label = self.hoist(index, item);
        }
        // An unnamed plain control can't be told apart or targeted by a ref alone.
        let anonymous = label.is_empty() && id.is_empty();
        if anonymous && !matches!(role, "field" | "list" | "checkbox" | "switch") {
            return;
        }

        let mut depth = 0;
        let mut ancestor = self.nodes[index].parent;
        while let Some(a) = ancestor {
            if self.owner[a].is_some_and(|owner| self.items[owner].node == a) {
                depth += 1;
            }
            ancestor = self.nodes[a].parent;
        }

        self.owner[index] = Some(item);
        self.items.push(Item {
            reference: 0,
            node: index,
            depth,
            role,
            label: clip(&label),
            value: value.map(|value| clip(&value)),
            id,
            flags,
            bounds,
            more_above: 0,
            more_below: 0,
        });
    }

    /// Take the text of plain views inside a control as its label, so the tap target carries it.
    fn hoist(&mut self, index: usize, item: usize) -> String {
        let end = self.subtree_end(index);
        let mut texts: Vec<String> = Vec::new();
        let mut child = index + 1;
        while child < end {
            let node = &self.nodes[child].node;
            if node.flags & INTERACTIVE != 0 {
                child = self.subtree_end(child);
                continue;
            }
            let text = own_label(node);
            if !text.is_empty() {
                if texts.len() < MAX_HOISTED {
                    texts.push(text.trim().to_string());
                }
                self.owner[child] = Some(item);
            }
            child += 1;
        }
        texts.join(", ")
    }

    /// Give items the refs of the same elements in `before`, and new numbers to the rest.
    pub fn keep_references(&mut self, before: &Screen) {
        let mut taken = vec![false; before.items.len()];
        let mut assigned: Vec<Option<u32>> = vec![None; self.items.len()];

        // Same role, label and id: the nearest one. Then same role nearby: changed in place.
        for exact in [true, false] {
            for (i, item) in self.items.iter().enumerate() {
                if assigned[i].is_some() {
                    continue;
                }
                let best = before
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(j, old)| {
                        !taken[*j]
                            && if exact {
                                item.same_element(old)
                            } else {
                                item.role == old.role
                                    && distance(item.center(), old.center()) <= NEAR_PX
                            }
                    })
                    .min_by_key(|(_, old)| distance(item.center(), old.center()));
                if let Some((j, old)) = best {
                    taken[j] = true;
                    assigned[i] = Some(old.reference);
                }
            }
        }

        let mut next = before.next_reference.max(1);
        for (item, reference) in self.items.iter_mut().zip(assigned) {
            item.reference = reference.unwrap_or_else(|| {
                next += 1;
                next - 1
            });
        }
        self.next_reference = next;
    }

    pub fn render(&self, bounds: bool) -> String {
        let mut out = String::new();
        let mut window = None;
        // Scrollables whose "more below" line goes after their last child: (depth, count).
        let mut below: Vec<(usize, u32)> = Vec::new();
        for item in &self.items {
            let item_window = self.nodes[item.node].window;
            if window != Some(item_window) {
                flush_below(&mut out, &mut below, 0);
                let info = &self.windows[item_window];
                let kind = if info.kind == TYPE_APPLICATION {
                    "app"
                } else {
                    "window"
                };
                let _ = writeln!(out, "{kind} {}", info.package);
                window = Some(item_window);
            }
            flush_below(&mut out, &mut below, item.depth);
            let _ = writeln!(out, "{}{}", indent(item.depth), item.line(bounds));
            if item.more_above > 0 {
                let _ = writeln!(
                    out,
                    "{}[{} more above]",
                    indent(item.depth + 1),
                    item.more_above
                );
            }
            if item.more_below > 0 {
                below.push((item.depth, item.more_below));
            }
        }
        flush_below(&mut out, &mut below, 0);
        if self.items.is_empty() {
            out.push_str("(no readable elements on screen)\n");
        }
        if self.keyboard {
            out.push_str("keyboard shown\n");
        }
        if self.truncated {
            out.push_str("(screen too large, some elements left out)\n");
        }
        out.trim_end().to_string()
    }

    /// The changes since `before`, or `None` when so much changed that a full snapshot reads better.
    pub fn diff(&self, before: &Screen, bounds: bool) -> Option<String> {
        if self.app() != before.app() {
            return None;
        }
        let mut lines = Vec::new();
        for old in &before.items {
            if self.item(old.reference).is_none() {
                lines.push(format!("- {}", old.line(false)));
            }
        }
        for item in &self.items {
            match before.item(item.reference) {
                None => lines.push(format!("+ {}", item.line(bounds))),
                Some(old) if item.label != old.label => lines.push(format!(
                    "~ @e{} {} -> {}",
                    item.reference,
                    quote(&old.label),
                    quote(&item.label)
                )),
                Some(old) if item.changed_from(old) => {
                    lines.push(format!("~ {}", item.line(bounds)))
                }
                Some(_) => {}
            }
        }
        let largest = self.items.len().max(before.items.len()).max(1);
        if lines.len() as f32 > NEW_SCREEN_SHARE * largest as f32 {
            return None;
        }
        if self.keyboard != before.keyboard {
            lines.push(
                if self.keyboard {
                    "+ keyboard shown"
                } else {
                    "- keyboard shown"
                }
                .into(),
            );
        }
        Some(if lines.is_empty() {
            "no change".into()
        } else {
            lines.join("\n")
        })
    }
}

fn flush_below(out: &mut String, below: &mut Vec<(usize, u32)>, depth: usize) {
    while below.last().is_some_and(|(owner, _)| *owner >= depth) {
        if let Some((owner, count)) = below.pop() {
            let _ = writeln!(out, "{}[{count} more below]", indent(owner + 1));
        }
    }
}

fn indent(depth: usize) -> String {
    "  ".repeat(depth)
}

pub fn center(bounds: [i32; 4]) -> [i32; 2] {
    [(bounds[0] + bounds[2]) / 2, (bounds[1] + bounds[3]) / 2]
}

fn distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}

/// Text, or the content description that Flutter and icon buttons use instead.
pub fn own_label(node: &Node) -> &str {
    if node.text.trim().is_empty() {
        node.desc.trim()
    } else {
        node.text.trim()
    }
}

pub fn short_id(resource_id: &str) -> &str {
    let id = resource_id.rsplit(":id/").next().unwrap_or(resource_id);
    // Release builds of some apps (Gboard) replace ids with this placeholder.
    if id.contains("obfuscated") {
        ""
    } else {
        id
    }
}

/// A short role name from the view class and flags.
pub fn role(node: &Node) -> &'static str {
    let class = node.class.rsplit('.').next().unwrap_or("");
    let has = |flag| node.has(flag);
    let named = |part: &str| class.contains(part);
    if has(flag::EDITABLE) || named("EditText") {
        "field"
    } else if named("Switch") {
        "switch"
    } else if named("CheckBox") {
        "checkbox"
    } else if named("RadioButton") {
        "radio"
    } else if named("Chip") {
        "chip"
    } else if named("SeekBar") || named("Slider") {
        "slider"
    } else if named("Spinner") {
        "dropdown"
    } else if named("WebView") {
        "web"
    } else if has(flag::SCROLLABLE) {
        "list"
    } else if has(flag::CHECKABLE) {
        "checkbox"
    } else if named("Button") || has(flag::CLICKABLE) || has(flag::LONG_CLICKABLE) {
        "button"
    } else if named("Image") {
        "image"
    } else {
        "text"
    }
}

fn clip(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.trim();
    if flat.chars().count() <= MAX_LABEL_CHARS {
        return flat.to_string();
    }
    let mut clipped: String = flat.chars().take(MAX_LABEL_CHARS - 1).collect();
    clipped.push('…');
    clipped
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::services::automation::protocol::Window;

    const ENABLED_VISIBLE: u32 = flag::ENABLED | flag::VISIBLE;
    const TAPPABLE: u32 = ENABLED_VISIBLE | flag::CLICKABLE | flag::FOCUSABLE;

    pub fn node(depth: u32, class: &str, text: &str, bounds: [i32; 4], flags: u32) -> Node {
        Node {
            depth,
            class: format!("android.widget.{class}"),
            package: "com.example".into(),
            text: text.into(),
            desc: String::new(),
            resource_id: String::new(),
            bounds,
            flags,
        }
    }

    pub fn with_id(mut node: Node, id: &str) -> Node {
        node.resource_id = format!("com.example:id/{id}");
        node
    }

    pub fn with_desc(mut node: Node, desc: &str) -> Node {
        node.desc = desc.into();
        node
    }

    pub fn window(kind: i32, nodes: Vec<Node>) -> Window {
        Window {
            kind,
            active: kind == TYPE_APPLICATION,
            nodes,
        }
    }

    fn status_bar() -> Window {
        let mut bar = window(
            TYPE_SYSTEM,
            vec![
                node(0, "FrameLayout", "", [0, 0, 1080, 132], ENABLED_VISIBLE),
                node(1, "TextView", "14:35", [81, 48, 159, 87], ENABLED_VISIBLE),
            ],
        );
        for n in &mut bar.nodes {
            n.package = "com.android.systemui".into();
        }
        bar
    }

    /// A settings-style list: rows are clickable wrappers around a title and a summary, and the
    /// rows below the fold are reported invisible with clipped bounds, as on a Pixel.
    pub fn settings() -> Tree {
        let mut nodes = vec![
            node(0, "FrameLayout", "", [0, 0, 1080, 2400], ENABLED_VISIBLE),
            with_id(
                node(1, "LinearLayout", "", [42, 153, 1038, 342], TAPPABLE),
                "search_action_bar",
            ),
            node(
                2,
                "TextView",
                "Search Settings",
                [189, 214, 523, 280],
                ENABLED_VISIBLE,
            ),
            with_id(
                node(
                    1,
                    "ScrollView",
                    "",
                    [0, 363, 1080, 2337],
                    ENABLED_VISIBLE | flag::SCROLLABLE | flag::FOCUSABLE,
                ),
                "main_content",
            ),
        ];
        let rows = [
            ("Network and internet", "Mobile, Wi-Fi, hotspot", 804, true),
            ("Connected devices", "Bluetooth, pairing", 998, true),
            ("Dark theme", "", 1192, true),
            ("Storage", "82% used", 2430, false),
            ("Battery", "100%", 2624, false),
        ];
        for (title, summary, top, visible) in rows {
            let shown = if visible { flag::VISIBLE } else { 0 };
            let bottom = if visible { top + 189 } else { 2337 };
            nodes.push(node(
                2,
                "LinearLayout",
                "",
                [0, top, 1080, bottom],
                (TAPPABLE & !flag::VISIBLE) | shown,
            ));
            nodes.push(with_id(
                node(
                    3,
                    "TextView",
                    title,
                    [221, top + 48, 534, top + 96],
                    flag::ENABLED | shown,
                ),
                "title",
            ));
            if !summary.is_empty() {
                nodes.push(with_id(
                    node(
                        3,
                        "TextView",
                        summary,
                        [221, top + 96, 685, top + 141],
                        flag::ENABLED | shown,
                    ),
                    "summary",
                ));
            }
            if title == "Dark theme" {
                nodes.push(with_id(
                    node(
                        3,
                        "Switch",
                        "",
                        [900, top + 60, 1000, top + 130],
                        TAPPABLE | flag::CHECKABLE,
                    ),
                    "switch_widget",
                ));
            }
        }
        Tree {
            windows: vec![status_bar(), window(TYPE_APPLICATION, nodes)],
            truncated: false,
            hidden: 0,
        }
    }

    fn compose_with_keyboard(field_text: &str) -> Tree {
        let mut keyboard = window(
            TYPE_INPUT_METHOD,
            vec![
                node(0, "FrameLayout", "", [0, 1500, 1080, 2400], ENABLED_VISIBLE),
                with_desc(
                    node(1, "FrameLayout", "", [5, 1768, 112, 1885], TAPPABLE),
                    "Q",
                ),
            ],
        );
        keyboard.nodes[0].package = "com.google.android.inputmethod.latin".into();
        let app = vec![
            node(0, "FrameLayout", "", [0, 0, 1080, 2400], ENABLED_VISIBLE),
            with_desc(node(1, "Button", "", [12, 154, 138, 280], TAPPABLE), "Back"),
            with_id(
                node(
                    1,
                    "EditText",
                    field_text,
                    [175, 300, 1006, 426],
                    TAPPABLE | flag::EDITABLE | flag::FOCUSED,
                ),
                "search_field",
            ),
            node(
                2,
                "TextView",
                "Name or number",
                [175, 341, 631, 386],
                ENABLED_VISIBLE,
            ),
            node(1, "View", "", [178, 426, 391, 552], TAPPABLE),
            node(2, "TextView", "Idea", [283, 467, 349, 512], ENABLED_VISIBLE),
        ];
        Tree {
            windows: vec![status_bar(), keyboard, window(TYPE_APPLICATION, app)],
            truncated: false,
            hidden: 0,
        }
    }

    #[test]
    fn renders_a_compact_tree() {
        let screen = Screen::new(settings());
        assert_eq!(
            screen.render(false),
            "app com.example\n\
             @e1 button \"Search Settings\"\n\
             @e2 list #main_content scrollable\n\
             \x20 @e3 button \"Network and internet, Mobile, Wi-Fi, hotspot\"\n\
             \x20 @e4 button \"Connected devices, Bluetooth, pairing\"\n\
             \x20 @e5 button \"Dark theme\"\n\
             \x20   @e6 switch #switch_widget off\n\
             \x20 [2 more below]"
        );
    }

    #[test]
    fn shows_fields_the_keyboard_and_hoisted_labels() {
        let screen = Screen::new(compose_with_keyboard(""));
        assert_eq!(
            screen.render(false),
            "app com.example\n\
             @e1 button \"Back\"\n\
             @e2 field \"Name or number\" focused \"\"\n\
             @e3 button \"Idea\"\n\
             keyboard shown"
        );
        assert_eq!(screen.app(), "com.example");
    }

    #[test]
    fn bounds_are_shown_on_request() {
        let screen = Screen::new(compose_with_keyboard(""));
        assert!(screen
            .render(true)
            .contains("@e1 button \"Back\" [12,154,138,280]"));
    }

    #[test]
    fn hoisted_text_belongs_to_its_control() {
        let screen = Screen::new(settings());
        let title = screen
            .nodes
            .iter()
            .position(|n| n.node.text == "Connected devices")
            .unwrap();
        assert_eq!(screen.item_of(title).unwrap().reference, 4);
    }

    #[test]
    fn diffs_typing_into_a_field() {
        let before = Screen::new(compose_with_keyboard(""));
        let mut after = Screen::new(compose_with_keyboard("Ann"));
        after.keep_references(&before);
        assert_eq!(
            after.diff(&before, false).unwrap(),
            "~ @e2 field \"Name or number\" focused \"Ann\""
        );
    }

    #[test]
    fn refs_follow_elements_and_new_ones_get_fresh_numbers() {
        let before = Screen::new(settings());
        let mut tree = settings();
        let app = &mut tree.windows[1].nodes;
        // "Connected devices" row disappears; the rows below move up into its place.
        let start = app
            .iter()
            .position(|n| n.text == "Connected devices")
            .unwrap()
            - 1;
        app.drain(start..start + 3);
        for n in app.iter_mut().skip(start) {
            n.bounds[1] -= 194;
            n.bounds[3] -= 194;
        }
        app.push(node(
            2,
            "Button",
            "Add device",
            [0, 2100, 1080, 2200],
            TAPPABLE,
        ));
        let mut after = Screen::new(tree);
        after.keep_references(&before);

        let dark = after
            .items
            .iter()
            .find(|i| i.label == "Dark theme")
            .unwrap();
        assert_eq!(dark.reference, 5, "a moved element keeps its ref");
        assert_eq!(
            after.diff(&before, false).unwrap(),
            "- @e4 button \"Connected devices, Bluetooth, pairing\"\n+ @e7 button \"Add device\""
        );
    }

    #[test]
    fn a_recycled_row_in_place_shows_as_changed() {
        let before = Screen::new(settings());
        let mut tree = settings();
        for n in &mut tree.windows[1].nodes {
            if n.text == "Network and internet" {
                n.text = "Display".into();
            }
        }
        let mut after = Screen::new(tree);
        after.keep_references(&before);
        assert_eq!(
            after.diff(&before, false).unwrap(),
            "~ @e3 \"Network and internet, Mobile, Wi-Fi, hotspot\" -> \"Display, Mobile, Wi-Fi, hotspot\""
        );
    }

    #[test]
    fn a_different_screen_is_not_diffed() {
        let before = Screen::new(settings());
        let mut after = Screen::new(compose_with_keyboard(""));
        after.keep_references(&before);
        assert!(after.diff(&before, false).is_none());

        let mut same = Screen::new(settings());
        same.keep_references(&before);
        assert_eq!(same.diff(&before, false).unwrap(), "no change");
    }

    #[test]
    fn an_empty_tree_says_so() {
        let tree = Tree {
            windows: vec![window(
                TYPE_APPLICATION,
                vec![node(
                    0,
                    "SurfaceView",
                    "",
                    [0, 0, 1080, 2400],
                    ENABLED_VISIBLE,
                )],
            )],
            truncated: false,
            hidden: 0,
        };
        assert_eq!(
            Screen::new(tree).render(false),
            "(no readable elements on screen)"
        );
    }

    #[test]
    fn roles_come_from_class_and_flags() {
        let n = |class, flags| node(0, class, "", [0, 0, 1, 1], flags);
        assert_eq!(role(&n("Button", 0)), "button");
        assert_eq!(role(&n("EditText", 0)), "field");
        assert_eq!(role(&n("View", flag::CLICKABLE)), "button");
        assert_eq!(role(&n("RecyclerView", flag::SCROLLABLE)), "list");
        assert_eq!(role(&n("SwitchMaterial", flag::CHECKABLE)), "switch");
        assert_eq!(role(&n("ImageView", 0)), "image");
        assert_eq!(role(&n("TextView", 0)), "text");
        assert_eq!(short_id("com.app:id/title"), "title");
        assert_eq!(short_id("0_resource_name_obfuscated"), "");
    }
}
