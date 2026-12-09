//! The app's accessibility tree, read the way assistive technologies and UI
//! tests read it on iOS: through the UIAccessibility protocol the app's
//! objects implement.
//!
//! The root comes from the `accessibilityElements` a view was given (Flutter's
//! engine sets its view's to `@[rootContainer]` once semantics are on, which
//! iOS-simulator builds of the engine always turn on). From there [`Walk`]
//! asks each object `accessibilityElementCount` and `accessibilityElementAtIndex:`
//! if it is a container, else `isAccessibilityElement`, `accessibilityLabel`,
//! `accessibilityValue`, `accessibilityHint`, `accessibilityIdentifier`,
//! `accessibilityTraits`, and `accessibilityFrame`. The emulator sends each
//! message to the guest on its main thread, between events, and hands the walk
//! the answer; the walk is plain data so it can be tested here.
//!
//! [`Tree`] then turns the raw containers and elements into what an agent
//! wants: elements with roles, frames in screen points, the point to tap,
//! and short ids, as JSON or as compact text.

use std::collections::{BTreeSet, VecDeque};

use serde_json::{Value, json};

/// The most objects one walk visits, so a cyclic or runaway tree ends.
const MAX_OBJECTS: usize = 4000;
/// Containers deeper than this are not opened.
const MAX_DEPTH: usize = 128;

/// `UIAccessibilityTraits` bits, as the UIAccessibility documentation names
/// them, with the names the tree reports.
pub const TRAITS: [(u64, &str); 17] = [
    (1 << 0, "button"),
    (1 << 1, "link"),
    (1 << 2, "image"),
    (1 << 3, "selected"),
    (1 << 4, "plays sound"),
    (1 << 5, "keyboard key"),
    (1 << 6, "static text"),
    (1 << 7, "summary element"),
    (1 << 8, "not enabled"),
    (1 << 9, "updates frequently"),
    (1 << 10, "search field"),
    (1 << 11, "starts media session"),
    (1 << 12, "adjustable"),
    (1 << 13, "allows direct interaction"),
    (1 << 14, "causes page turn"),
    (1 << 15, "tab bar"),
    (1 << 16, "header"),
];
const BUTTON: u64 = 1 << 0;
const LINK: u64 = 1 << 1;
const IMAGE: u64 = 1 << 2;
const SELECTED: u64 = 1 << 3;
const KEYBOARD_KEY: u64 = 1 << 5;
const STATIC_TEXT: u64 = 1 << 6;
const NOT_ENABLED: u64 = 1 << 8;
const SEARCH_FIELD: u64 = 1 << 10;
const ADJUSTABLE: u64 = 1 << 12;
const TAB_BAR: u64 = 1 << 15;
const HEADER: u64 = 1 << 16;

/// What the walk expects a message to return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// An integer, `BOOL`, or object in x0.
    Word,
    /// An `NSString`, or nil.
    Text,
    /// A `CGRect` in d0 to d3.
    Rect,
    /// Not sent: whether the receiver implements the selector.
    Implements,
}

/// A message for the emulator to send on the guest's main thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub receiver: u64,
    pub selector: &'static [u8],
    /// The one argument after the selector, if any.
    pub argument: Option<u64>,
    pub want: Want,
}

/// A message's result.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The receiver doesn't implement the selector (or isn't an object the
    /// emulator can send it to); the walk uses UIKit's default.
    Missing,
    Word(u64),
    Text(Option<String>),
    Rect([f64; 4]),
}

/// One object of the raw tree, as the app answered for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawNode {
    /// A container answered `accessibilityElementCount`; its items are its
    /// children.
    pub container: bool,
    pub is_element: bool,
    pub label: Option<String>,
    pub value: Option<String>,
    pub hint: Option<String>,
    pub identifier: Option<String>,
    pub traits: u64,
    /// `x, y, width, height` in screen points.
    pub frame: [f64; 4],
    /// The element takes text: it implements `insertText:` (UIKeyInput).
    pub text_input: bool,
    pub children: Vec<RawNode>,
}

/// The element properties read in order, after the container probe.
const PROPERTIES: [(&[u8], Want); 8] = [
    (b"isAccessibilityElement", Want::Word),
    (b"accessibilityLabel", Want::Text),
    (b"accessibilityValue", Want::Text),
    (b"accessibilityHint", Want::Text),
    (b"accessibilityIdentifier", Want::Text),
    (b"accessibilityTraits", Want::Word),
    (b"accessibilityFrame", Want::Rect),
    (b"insertText:", Want::Implements),
];

enum Task {
    /// Asks whether `object` is a container.
    Probe { object: u64, depth: usize },
    /// Reads the items of the container at `path`.
    Container { object: u64, path: Vec<usize>, count: u64, next: u64, depth: usize },
    /// Reads property `step` of the element at `path`.
    Element { object: u64, path: Vec<usize>, step: usize },
}

/// Walks the accessibility tree from its roots, one message at a time.
pub struct Walk {
    roots: VecDeque<u64>,
    tree: Vec<RawNode>,
    /// The containers whose items are being read, innermost last; a new node
    /// goes into the last one, else at the top level.
    tasks: Vec<Task>,
    visited: BTreeSet<u64>,
    /// Set when the walk stopped at [`MAX_OBJECTS`].
    pub truncated: bool,
    awaiting: bool,
}

/// What to do next.
pub enum Step {
    Send(Message),
    Done(Vec<RawNode>),
}

impl Walk {
    pub fn new(roots: impl IntoIterator<Item = u64>) -> Self {
        Self {
            roots: roots.into_iter().filter(|&root| root != 0).collect(),
            tree: Vec::new(),
            tasks: Vec::new(),
            visited: BTreeSet::new(),
            truncated: false,
            awaiting: false,
        }
    }

    /// Takes the answer to the last message (`None` at the start) and
    /// returns the next message, or the tree when the walk is complete.
    pub fn next(&mut self, answer: Option<Answer>) -> Step {
        if self.awaiting
            && let Some(answer) = answer
        {
            self.awaiting = false;
            self.apply(answer);
        }
        loop {
            let message = match self.tasks.last_mut() {
                None => {
                    let Some(root) = self.roots.pop_front() else {
                        return Step::Done(std::mem::take(&mut self.tree));
                    };
                    if self.visited.insert(root) {
                        self.tasks.push(Task::Probe { object: root, depth: 0 });
                    }
                    continue;
                }
                Some(Task::Probe { object, .. }) => Message {
                    receiver: *object,
                    selector: b"accessibilityElementCount",
                    argument: None,
                    want: Want::Word,
                },
                Some(Task::Container { object, count, next, .. }) => {
                    if *next >= *count {
                        self.tasks.pop();
                        continue;
                    }
                    Message {
                        receiver: *object,
                        selector: b"accessibilityElementAtIndex:",
                        argument: Some(*next),
                        want: Want::Word,
                    }
                }
                Some(Task::Element { object, step, .. }) => {
                    let Some(&(selector, want)) = PROPERTIES.get(*step) else {
                        self.tasks.pop();
                        continue;
                    };
                    Message { receiver: *object, selector, argument: None, want }
                }
            };
            self.awaiting = true;
            return Step::Send(message);
        }
    }

    fn node(&mut self, path: &[usize]) -> &mut RawNode {
        let (&first, rest) = path.split_first().expect("a node path is never empty");
        let mut node = &mut self.tree[first];
        for &index in rest {
            node = &mut node.children[index];
        }
        node
    }

    /// Adds a node under the innermost open container and returns its path.
    fn add(&mut self, node: RawNode) -> Vec<usize> {
        let parent = self.tasks.iter().rev().find_map(|task| match task {
            Task::Container { path, .. } => Some(path.clone()),
            _ => None,
        });
        match parent {
            Some(mut path) => {
                let children = &mut self.node(&path).children;
                children.push(node);
                path.push(children.len() - 1);
                path
            }
            None => {
                self.tree.push(node);
                vec![self.tree.len() - 1]
            }
        }
    }

    fn apply(&mut self, answer: Answer) {
        let Some(task) = self.tasks.pop() else { return };
        match task {
            Task::Probe { object, depth } => {
                let count = match answer {
                    Answer::Word(count) => count as i64,
                    _ => 0,
                };
                if count > 0 && depth < MAX_DEPTH {
                    let path = self.add(RawNode { container: true, ..RawNode::default() });
                    self.tasks.push(Task::Container {
                        object,
                        path,
                        count: count.min(MAX_OBJECTS as i64) as u64,
                        next: 0,
                        depth,
                    });
                } else {
                    let path = self.add(RawNode::default());
                    self.tasks.push(Task::Element { object, path, step: 0 });
                }
            }
            Task::Container { object, path, count, next, depth } => {
                self.tasks.push(Task::Container { object, path, count, next: next + 1, depth });
                if let Answer::Word(item) = answer
                    && item != 0
                    && self.visited.insert(item)
                {
                    if self.visited.len() > MAX_OBJECTS {
                        self.truncated = true;
                        self.roots.clear();
                        self.tasks.clear();
                        return;
                    }
                    self.tasks.push(Task::Probe { object: item, depth: depth + 1 });
                }
            }
            Task::Element { object, path, step } => {
                let node = self.node(&path);
                match (PROPERTIES[step].0, answer) {
                    (b"isAccessibilityElement", Answer::Word(word)) => node.is_element = word & 0xff != 0,
                    (b"accessibilityLabel", Answer::Text(text)) => node.label = text,
                    (b"accessibilityValue", Answer::Text(text)) => node.value = text,
                    (b"accessibilityHint", Answer::Text(text)) => node.hint = text,
                    (b"accessibilityIdentifier", Answer::Text(text)) => node.identifier = text,
                    (b"accessibilityTraits", Answer::Word(traits)) => node.traits = traits,
                    (b"accessibilityFrame", Answer::Rect(frame)) => node.frame = frame,
                    (b"insertText:", Answer::Word(word)) => node.text_input = word != 0,
                    _ => {}
                }
                self.tasks.push(Task::Element { object, path, step: step + 1 });
            }
        }
    }
}

/// One element of the tree an agent sees.
#[derive(Clone, Debug, PartialEq)]
pub struct UiElement {
    pub id: String,
    pub role: &'static str,
    pub label: String,
    pub value: String,
    pub hint: String,
    pub identifier: String,
    pub traits: u64,
    pub frame: [f64; 4],
    /// Whether VoiceOver would stop on it (`isAccessibilityElement`).
    pub is_element: bool,
    pub children: Vec<UiElement>,
}

impl UiElement {
    /// The trait names, such as `button` and `selected`.
    pub fn trait_names(&self) -> Vec<&'static str> {
        TRAITS
            .iter()
            .filter(|(bit, _)| self.traits & bit != 0)
            .map(|&(_, name)| name)
            .collect()
    }

    /// The states worth showing next to the role.
    fn states(&self) -> Vec<&'static str> {
        let mut states = Vec::new();
        if self.traits & SELECTED != 0 {
            states.push("selected");
        }
        if self.traits & NOT_ENABLED != 0 {
            states.push("disabled");
        }
        states
    }

    /// The point to tap: the centre of the part of the frame on `screen`
    /// (width and height in points), or `None` when none of it is.
    pub fn tap_point(&self, screen: [f64; 2]) -> Option<[f64; 2]> {
        let [x, y, width, height] = self.frame;
        let (left, top) = (x.max(0.0), y.max(0.0));
        let (right, bottom) = ((x + width).min(screen[0]), (y + height).min(screen[1]));
        (right > left && bottom > top).then(|| [(left + right) / 2.0, (top + bottom) / 2.0])
    }

    pub fn to_json(&self, screen: [f64; 2]) -> Value {
        let mut object = json!({
            "id": self.id,
            "role": self.role,
            "frame": { "x": round(self.frame[0]), "y": round(self.frame[1]), "width": round(self.frame[2]), "height": round(self.frame[3]) },
        });
        let fields = [
            ("label", &self.label),
            ("value", &self.value),
            ("hint", &self.hint),
            ("identifier", &self.identifier),
        ];
        for (key, text) in fields {
            if !text.is_empty() {
                object[key] = json!(text);
            }
        }
        let traits = self.trait_names();
        if !traits.is_empty() {
            object["traits"] = json!(traits);
        }
        match self.tap_point(screen) {
            Some([x, y]) => object["center"] = json!({ "x": round(x), "y": round(y) }),
            None => object["offscreen"] = json!(true),
        }
        if !self.is_element {
            object["is_element"] = json!(false);
        }
        if !self.children.is_empty() {
            object["children"] = Value::Array(self.children.iter().map(|child| child.to_json(screen)).collect());
        }
        object
    }

    fn walk<'a>(&'a self, out: &mut Vec<&'a UiElement>) {
        out.push(self);
        for child in &self.children {
            child.walk(out);
        }
    }
}

fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn role(node: &RawNode) -> &'static str {
    let traits = node.traits;
    if node.text_input {
        if traits & SEARCH_FIELD != 0 { "search field" } else { "text field" }
    } else if traits & BUTTON != 0 && matches!(node.value.as_deref(), Some("0" | "1")) {
        // A switch or check box: UISwitch reports its state as "1" or "0".
        "toggle"
    } else if traits & BUTTON != 0 {
        "button"
    } else if traits & LINK != 0 {
        "link"
    } else if traits & SEARCH_FIELD != 0 {
        "search field"
    } else if traits & ADJUSTABLE != 0 {
        "adjustable"
    } else if traits & HEADER != 0 {
        "header"
    } else if traits & IMAGE != 0 {
        "image"
    } else if traits & KEYBOARD_KEY != 0 {
        "key"
    } else if traits & TAB_BAR != 0 {
        "tab bar"
    } else if traits & STATIC_TEXT != 0 {
        "text"
    } else if node.is_element {
        "element"
    } else {
        "group"
    }
}

/// The tree an agent sees, with the screen size its frames are in.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    pub screen: [f64; 2],
    pub roots: Vec<UiElement>,
    pub truncated: bool,
}

impl Tree {
    /// Simplifies the raw tree: a container stands for the element it lists
    /// first (Flutter's `SemanticsObjectContainer` lists its node, then the
    /// node's children), and objects with nothing to say (not elements, no
    /// label, value, hint, or identifier) give their place to their children.
    pub fn new(raw: Vec<RawNode>, screen: [f64; 2], truncated: bool) -> Self {
        fn fold(mut node: RawNode) -> RawNode {
            if node.container && node.children.first().is_some_and(|first| !first.container) {
                let mut children = std::mem::take(&mut node.children);
                let mut first = children.remove(0);
                first.children = children;
                node = first;
            }
            node.children = node.children.into_iter().map(fold).collect();
            node
        }
        fn keep(node: RawNode, out: &mut Vec<UiElement>, next_id: &mut usize) {
            let says = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.is_empty());
            let shown = node.is_element || says(&node.label) || says(&node.value) || says(&node.hint) || says(&node.identifier);
            if !shown {
                for child in node.children {
                    keep(child, out, next_id);
                }
                return;
            }
            *next_id += 1;
            let mut element = UiElement {
                id: format!("e{next_id}"),
                role: role(&node),
                label: node.label.clone().unwrap_or_default(),
                value: node.value.clone().unwrap_or_default(),
                hint: node.hint.clone().unwrap_or_default(),
                identifier: node.identifier.clone().unwrap_or_default(),
                traits: node.traits,
                frame: node.frame,
                is_element: node.is_element,
                children: Vec::new(),
            };
            for child in node.children {
                keep(child, &mut element.children, next_id);
            }
            out.push(element);
        }
        let mut roots = Vec::new();
        let mut next_id = 0;
        for node in raw {
            keep(fold(node), &mut roots, &mut next_id);
        }
        Self { screen, roots, truncated }
    }

    #[cfg(test)]
    pub fn from_json(value: &Value) -> Result<Self, String> {
        fn element(value: &Value) -> Result<UiElement, String> {
            let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
            let frame = &value["frame"];
            let number = |key: &str| frame[key].as_f64().ok_or_else(|| format!("an element's frame has no {key}"));
            let traits = value["traits"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(|name| TRAITS.iter().find(|(_, known)| *known == name).map(|(bit, _)| bit))
                .fold(0, |all, bit| all | bit);
            let role = value["role"].as_str().unwrap_or("element");
            Ok(UiElement {
                id: text("id"),
                role: ROLES.iter().copied().find(|known| *known == role).unwrap_or("element"),
                label: text("label"),
                value: text("value"),
                hint: text("hint"),
                identifier: text("identifier"),
                traits,
                frame: [number("x")?, number("y")?, number("width")?, number("height")?],
                is_element: value["is_element"].as_bool().unwrap_or(true),
                children: value["children"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(element)
                    .collect::<Result<_, _>>()?,
            })
        }
        let screen = &value["screen"];
        Ok(Self {
            screen: [
                screen["width"].as_f64().ok_or("the tree has no screen width")?,
                screen["height"].as_f64().ok_or("the tree has no screen height")?,
            ],
            roots: value["elements"]
                .as_array()
                .into_iter()
                .flatten()
                .map(element)
                .collect::<Result<_, _>>()?,
            truncated: value["truncated"].as_bool().unwrap_or(false),
        })
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "screen": { "width": self.screen[0], "height": self.screen[1] },
            "elements": self.roots.iter().map(|root| root.to_json(self.screen)).collect::<Vec<_>>(),
        });
        if self.truncated {
            value["truncated"] = json!(true);
        }
        value
    }

    /// Every element, depth first.
    pub fn elements(&self) -> Vec<&UiElement> {
        let mut out = Vec::new();
        for root in &self.roots {
            root.walk(&mut out);
        }
        out
    }

    /// One line per element, indented by depth:
    /// `e3 button "Add one" @ (195, 210) [16,186 358x48]`.
    pub fn to_text(&self) -> String {
        fn line(element: &UiElement, depth: usize, screen: [f64; 2], out: &mut String) {
            out.push_str(&"  ".repeat(depth));
            out.push_str(&element.id);
            out.push(' ');
            out.push_str(element.role);
            if !element.label.is_empty() {
                out.push_str(&format!(" {}", quoted(&element.label)));
            }
            if element.role == "toggle" {
                out.push_str(if element.value == "1" { " on" } else { " off" });
            } else if !element.value.is_empty() {
                out.push_str(&format!(" value={}", quoted(&element.value)));
            }
            for state in element.states() {
                out.push(' ');
                out.push_str(state);
            }
            if !element.hint.is_empty() {
                out.push_str(&format!(" hint={}", quoted(&element.hint)));
            }
            if !element.identifier.is_empty() {
                out.push_str(&format!(" #{}", element.identifier));
            }
            match element.tap_point(screen) {
                Some([x, y]) => out.push_str(&format!(" @ ({}, {})", round(x), round(y))),
                None => out.push_str(" (off screen)"),
            }
            let [x, y, width, height] = element.frame.map(round);
            out.push_str(&format!(" [{x},{y} {width}x{height}]\n"));
            for child in &element.children {
                line(child, depth + 1, screen, out);
            }
        }
        let mut out = format!(
            "Screen {} x {} points. Each line: id, role, label, state, the point to tap (@), and the frame [x,y widthxheight].\n",
            self.screen[0], self.screen[1]
        );
        if self.roots.is_empty() {
            out.push_str("(no accessibility elements yet: the app may still be starting, or draws without UIAccessibility)\n");
        }
        for root in &self.roots {
            line(root, 0, self.screen, &mut out);
        }
        if self.truncated {
            out.push_str("(the tree was cut short: it has more than 4000 objects)\n");
        }
        out
    }

    /// The element a `tap_element` request names: by `id`, `identifier`, or
    /// `label` (exactly, ignoring case, else as part of the label), with
    /// `index` choosing among several matches.
    pub fn find(&self, query: &Query) -> Result<&UiElement, String> {
        let all = self.elements();
        let describe = |element: &UiElement| {
            let mut text = format!("{} {}", element.id, element.role);
            if !element.label.is_empty() {
                text.push_str(&format!(" {}", quoted(&element.label)));
            }
            if !element.identifier.is_empty() {
                text.push_str(&format!(" #{}", element.identifier));
            }
            text
        };
        let candidates: Vec<&UiElement> = if let Some(id) = &query.id {
            all.iter().copied().filter(|element| element.id == *id).collect()
        } else if let Some(identifier) = &query.identifier {
            all.iter().copied().filter(|element| element.identifier == *identifier).collect()
        } else if let Some(label) = &query.label {
            let wanted = label.trim().to_lowercase();
            let exact: Vec<&UiElement> = all
                .iter()
                .copied()
                .filter(|element| element.label.trim().to_lowercase() == wanted)
                .collect();
            if exact.is_empty() {
                all.iter()
                    .copied()
                    .filter(|element| element.label.to_lowercase().contains(&wanted))
                    .collect()
            } else {
                exact
            }
        } else {
            return Err("Name the element with label, id, or identifier.".into());
        };
        let candidates: Vec<&UiElement> = match &query.role {
            Some(role) => candidates.into_iter().filter(|element| element.role == role).collect(),
            None => candidates,
        };
        let what = query.describe();
        match (candidates.as_slice(), query.index) {
            ([], _) => {
                let labels: Vec<String> = all
                    .iter()
                    .filter(|element| !element.label.is_empty() || !element.identifier.is_empty())
                    .take(30)
                    .map(|element| describe(element))
                    .collect();
                Err(if labels.is_empty() {
                    format!("No element matches {what}, and the screen has no labelled elements.")
                } else {
                    format!("No element matches {what}. Elements with labels:\n{}", labels.join("\n"))
                })
            }
            ([only], None | Some(0)) => Ok(only),
            (many, Some(index)) => many.get(index).copied().ok_or_else(|| {
                format!("{what} matches {} elements; index {index} is out of range.", many.len())
            }),
            (many, None) => Err(format!(
                "{what} matches {} elements; pass index (0 for the first) or an id:\n{}",
                many.len(),
                many.iter().map(|element| describe(element)).collect::<Vec<_>>().join("\n")
            )),
        }
    }
}

#[cfg(test)]
const ROLES: [&str; 13] = [
    "text field",
    "search field",
    "toggle",
    "button",
    "link",
    "adjustable",
    "header",
    "image",
    "key",
    "tab bar",
    "text",
    "element",
    "group",
];

/// Which element to act on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub label: Option<String>,
    pub id: Option<String>,
    pub identifier: Option<String>,
    pub role: Option<String>,
    pub index: Option<usize>,
}

impl Query {
    pub fn from_json(value: &Value) -> Self {
        let text = |key: &str| value[key].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
        Self {
            label: text("label"),
            id: text("id"),
            identifier: text("identifier"),
            role: text("role"),
            index: value["index"].as_u64().map(|index| index as usize),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({});
        for (key, text) in [("label", &self.label), ("id", &self.id), ("identifier", &self.identifier), ("role", &self.role)] {
            if let Some(text) = text {
                value[key] = json!(text);
            }
        }
        if let Some(index) = self.index {
            value["index"] = json!(index);
        }
        value
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(id) = &self.id {
            parts.push(format!("id {id}"));
        }
        if let Some(identifier) = &self.identifier {
            parts.push(format!("identifier {}", quoted(identifier)));
        }
        if let Some(label) = &self.label {
            parts.push(format!("label {}", quoted(label)));
        }
        if let Some(role) = &self.role {
            parts.push(format!("role {role}"));
        }
        parts.join(", ")
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake app: objects 1.. with containers and elements, answering the
    /// walk's messages as the guest would.
    struct FakeApp {
        containers: Vec<(u64, Vec<u64>)>,
        elements: Vec<(u64, RawNode)>,
    }

    impl FakeApp {
        fn answer(&self, message: &Message) -> Answer {
            if let Some((_, items)) = self.containers.iter().find(|(object, _)| *object == message.receiver) {
                return match message.selector {
                    b"accessibilityElementCount" => Answer::Word(items.len() as u64),
                    b"accessibilityElementAtIndex:" => {
                        Answer::Word(items.get(message.argument.unwrap() as usize).copied().unwrap_or(0))
                    }
                    _ => Answer::Missing,
                };
            }
            let (_, node) = self.elements.iter().find(|(object, _)| *object == message.receiver).unwrap();
            match message.selector {
                b"accessibilityElementCount" => Answer::Missing,
                b"isAccessibilityElement" => Answer::Word(u64::from(node.is_element)),
                b"accessibilityLabel" => Answer::Text(node.label.clone()),
                b"accessibilityValue" => Answer::Text(node.value.clone()),
                b"accessibilityHint" => Answer::Text(node.hint.clone()),
                b"accessibilityIdentifier" => Answer::Text(node.identifier.clone()),
                b"accessibilityTraits" => Answer::Word(node.traits),
                b"accessibilityFrame" => Answer::Rect(node.frame),
                b"insertText:" => Answer::Word(u64::from(node.text_input)),
                _ => Answer::Missing,
            }
        }

        fn walk(&self, roots: &[u64]) -> Vec<RawNode> {
            let mut walk = Walk::new(roots.iter().copied());
            let mut answer = None;
            loop {
                match walk.next(answer.take()) {
                    Step::Send(message) => answer = Some(self.answer(&message)),
                    Step::Done(tree) => return tree,
                }
            }
        }
    }

    fn element(label: &str, traits: u64, frame: [f64; 4]) -> RawNode {
        RawNode {
            is_element: !label.is_empty(),
            label: (!label.is_empty()).then(|| label.to_owned()),
            traits,
            frame,
            ..RawNode::default()
        }
    }

    /// Flutter's shape: the root container lists the root node, then a
    /// container for a node with children, then a leaf.
    fn flutter_like() -> FakeApp {
        FakeApp {
            containers: vec![(100, vec![1, 101, 4]), (101, vec![2, 3, 5])],
            elements: vec![
                (1, element("", 0, [0.0, 0.0, 390.0, 844.0])),
                (2, element("", 0, [0.0, 100.0, 390.0, 700.0])),
                (3, element("Add one", BUTTON, [16.0, 186.0, 358.0, 48.0])),
                (4, element("Semantics fixture", HEADER, [0.0, 47.0, 390.0, 56.0])),
                (
                    5,
                    RawNode {
                        is_element: true,
                        label: Some("Name".into()),
                        hint: Some("Your name".into()),
                        text_input: true,
                        frame: [16.0, 300.0, 358.0, 56.0],
                        ..RawNode::default()
                    },
                ),
            ],
        }
    }

    #[test]
    fn walks_containers_and_elements() {
        let raw = flutter_like().walk(&[100]);
        assert_eq!(raw.len(), 1);
        assert!(raw[0].container);
        assert_eq!(raw[0].children.len(), 3);
        assert!(raw[0].children[1].container);
        assert_eq!(raw[0].children[1].children[1].label.as_deref(), Some("Add one"));
        assert_eq!(raw[0].children[1].children[1].frame, [16.0, 186.0, 358.0, 48.0]);
        assert!(raw[0].children[1].children[2].text_input);
    }

    #[test]
    fn simplifies_to_labelled_elements_with_roles() {
        let tree = Tree::new(flutter_like().walk(&[100]), [390.0, 844.0], false);
        let elements = tree.elements();
        let summary: Vec<(&str, &str, &str)> =
            elements.iter().map(|element| (element.id.as_str(), element.role, element.label.as_str())).collect();
        assert_eq!(
            summary,
            [("e1", "button", "Add one"), ("e2", "text field", "Name"), ("e3", "header", "Semantics fixture")]
        );
        assert_eq!(elements[0].tap_point(tree.screen), Some([195.0, 210.0]));
        let text = tree.to_text();
        assert!(text.contains("e1 button \"Add one\" @ (195, 210) [16,186 358x48]"), "{text}");
        assert!(text.contains("e2 text field \"Name\" hint=\"Your name\""), "{text}");
    }

    #[test]
    fn json_round_trips() {
        let tree = Tree::new(flutter_like().walk(&[100]), [390.0, 844.0], false);
        let json = tree.to_json();
        assert_eq!(json["elements"][0]["center"], json!({ "x": 195.0, "y": 210.0 }));
        assert_eq!(json["elements"][0]["traits"], json!(["button"]));
        assert_eq!(Tree::from_json(&json).unwrap(), tree);
    }

    #[test]
    fn walk_survives_cycles_and_missing_answers() {
        let app = FakeApp {
            containers: vec![(100, vec![100, 1, 0])],
            elements: vec![(1, element("Only", STATIC_TEXT, [0.0, 0.0, 10.0, 10.0]))],
        };
        let tree = Tree::new(app.walk(&[100, 100, 0]), [100.0, 100.0], false);
        assert_eq!(tree.elements().len(), 1);
        assert_eq!(tree.roots[0].role, "text");
    }

    #[test]
    fn finds_elements_by_label_id_and_identifier() {
        let mut raw = flutter_like().walk(&[100]);
        raw[0].children[1].children.push(RawNode {
            identifier: Some("tap-count".into()),
            ..element("Taps: 0", STATIC_TEXT, [16.0, 120.0, 100.0, 30.0])
        });
        raw[0].children[1].children.push(element("Add one more", BUTTON, [16.0, 400.0, 100.0, 30.0]));
        raw[0].children[1].children.push(element("Hidden", BUTTON, [16.0, 900.0, 100.0, 30.0]));
        let tree = Tree::new(raw, [390.0, 844.0], false);
        let query = |label: &str| Query { label: Some(label.into()), ..Query::default() };
        assert_eq!(tree.find(&query("add one")).unwrap().label, "Add one");
        let ambiguous = tree.find(&query("add")).unwrap_err();
        assert!(ambiguous.contains("matches 2 elements"), "{ambiguous}");
        assert_eq!(tree.find(&Query { index: Some(1), ..query("add") }).unwrap().label, "Add one more");
        let missing = tree.find(&query("Delete")).unwrap_err();
        assert!(missing.contains("No element matches label \"Delete\"") && missing.contains("Add one"), "{missing}");
        let by_identifier = Query { identifier: Some("tap-count".into()), ..Query::default() };
        assert_eq!(tree.find(&by_identifier).unwrap().label, "Taps: 0");
        let by_id = Query { id: Some("e1".into()), ..Query::default() };
        assert_eq!(tree.find(&by_id).unwrap().label, "Add one");
        let by_role = Query { role: Some("text field".into()), ..query("name") };
        assert_eq!(tree.find(&by_role).unwrap().role, "text field");
        assert_eq!(tree.find(&query("Hidden")).unwrap().tap_point(tree.screen), None);
        assert_eq!(Query::from_json(&by_role.to_json()), by_role);
    }

    #[test]
    fn names_toggles_and_states() {
        let switch = RawNode {
            value: Some("1".into()),
            ..element("Notifications", BUTTON | NOT_ENABLED, [0.0, 0.0, 10.0, 10.0])
        };
        let tree = Tree::new(vec![switch], [100.0, 100.0], false);
        assert_eq!(tree.roots[0].role, "toggle");
        assert_eq!(tree.roots[0].trait_names(), ["button", "not enabled"]);
        assert!(tree.to_text().contains("e1 toggle \"Notifications\" on disabled @ (5, 5)"));
    }
}
