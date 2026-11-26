//! `UIPasteboard`: the general pasteboard, named pasteboards, and syncing the
//! general pasteboard with the host clipboard.
//!
//! A pasteboard holds items, each a set of values keyed by uniform type
//! identifier. The simulator keeps text values. Like "Automatically Sync
//! Pasteboard" in Xcode's Simulator, the preview window can sync the general
//! pasteboard with the host clipboard: what the app copies goes to the host
//! clipboard, and text copied on the host shows up when the app next reads the
//! pasteboard. `YCODE_PASTEBOARD` puts text on the general pasteboard at launch.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// The type identifiers of plain text, preferred first.
pub const TEXT_TYPES: [&str; 3] = ["public.utf8-plain-text", "public.plain-text", "public.text"];
pub const GENERAL_NAME: &str = "com.apple.UIKit.pboard.general";

pub const PASTEBOARD_STRING_GLOBALS: &[(&str, &[u8])] = &[
    ("_UIPasteboardChangedNotification", b"UIPasteboardChangedNotification"),
    ("_UIPasteboardRemovedNotification", b"UIPasteboardRemovedNotification"),
    ("_UIPasteboardChangedTypesAddedKey", b"UIPasteboardChangedTypesAddedKey"),
    ("_UIPasteboardChangedTypesRemovedKey", b"UIPasteboardChangedTypesRemovedKey"),
    ("_UIPasteboardNameGeneral", b"com.apple.UIKit.pboard.general"),
    ("_UIPasteboardNameFind", b"com.apple.UIKit.pboard.find"),
    ("_UIPasteboardOptionExpirationDate", b"UIPasteboardOptionExpirationDate"),
    ("_UIPasteboardOptionLocalOnly", b"UIPasteboardOptionLocalOnly"),
];

/// The host clipboard, read and written as text.
pub trait HostClipboard {
    fn text(&mut self) -> Option<String>;
    fn set_text(&mut self, text: &str);
}

/// The desktop clipboard through `arboard`.
struct DesktopClipboard(arboard::Clipboard);

impl HostClipboard for DesktopClipboard {
    fn text(&mut self) -> Option<String> {
        self.0.get_text().ok()
    }

    fn set_text(&mut self, text: &str) {
        let _ = self.0.set_text(text.to_owned());
    }
}

/// Whether the general pasteboard follows the host clipboard. The preview
/// turns it on; headless runs leave it off.
static SYNC_WITH_HOST: AtomicBool = AtomicBool::new(false);

pub fn set_host_sync(enabled: bool) {
    SYNC_WITH_HOST.store(enabled, Ordering::Relaxed);
}

pub fn host_sync() -> bool {
    SYNC_WITH_HOST.load(Ordering::Relaxed)
}

/// One pasteboard item: values by type identifier.
pub type Item = BTreeMap<String, String>;

#[derive(Debug, Default)]
pub struct Pasteboard {
    pub name: String,
    items: Vec<Item>,
    change_count: i64,
}

impl Pasteboard {
    fn named(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn change_count(&self) -> i64 {
        self.change_count
    }

    /// The text of each item that has text.
    pub fn strings(&self) -> Vec<String> {
        self.items.iter().filter_map(item_text).map(str::to_owned).collect()
    }

    pub fn string(&self) -> Option<String> {
        self.items.iter().find_map(item_text).map(str::to_owned)
    }

    pub fn types(&self) -> Vec<String> {
        let mut types: Vec<String> = Vec::new();
        for item in &self.items {
            for key in item.keys() {
                if !types.contains(key) {
                    types.push(key.clone());
                }
            }
        }
        types
    }

    pub fn value(&self, kind: &str) -> Option<String> {
        self.items.first().and_then(|item| item.get(kind)).cloned()
    }

    /// Replaces the items; returns the new change count.
    pub fn set_items(&mut self, items: Vec<Item>) -> i64 {
        self.items = items;
        self.change_count += 1;
        self.change_count
    }

    pub fn add_items(&mut self, items: Vec<Item>) -> i64 {
        self.items.extend(items);
        self.change_count += 1;
        self.change_count
    }

    pub fn set_strings(&mut self, strings: Vec<String>) -> i64 {
        self.set_items(strings.into_iter().map(text_item).collect())
    }
}

fn item_text(item: &Item) -> Option<&str> {
    TEXT_TYPES.iter().find_map(|kind| item.get(*kind)).map(String::as_str)
}

pub fn text_item(text: String) -> Item {
    Item::from([(TEXT_TYPES[0].to_owned(), text)])
}


/// The app's pasteboards: index 0 is the general pasteboard.
pub struct Pasteboards {
    boards: Vec<Pasteboard>,
    host: Option<Box<dyn HostClipboard>>,
    /// The host clipboard text when the simulator last read or wrote it.
    host_seen: Option<String>,
    host_failed: bool,
    /// Overrides the global sync setting, for tests.
    sync: Option<bool>,
}

impl Default for Pasteboards {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Pasteboards {
    pub fn new(seed: Option<String>) -> Self {
        let mut general = Pasteboard::named(GENERAL_NAME);
        if let Some(text) = seed {
            general.set_strings(vec![text]);
        }
        Self { boards: vec![general], host: None, host_seen: None, host_failed: false, sync: None }
    }

    /// The pasteboards with `YCODE_PASTEBOARD` on the general pasteboard.
    pub fn from_env() -> Self {
        Self::new(std::env::var("YCODE_PASTEBOARD").ok())
    }

    #[cfg(test)]
    fn with_host(host: Box<dyn HostClipboard>) -> Self {
        let mut boards = Self::new(None);
        boards.host = Some(host);
        boards.sync = Some(false);
        boards
    }

    fn syncing(&self) -> bool {
        self.sync.unwrap_or_else(host_sync)
    }

    /// The pasteboard with this name, created when `create` is set. Returns
    /// its index.
    pub fn named(&mut self, name: &str, create: bool) -> Option<usize> {
        if let Some(index) = self.boards.iter().position(|board| board.name == name) {
            return Some(index);
        }
        create.then(|| {
            self.boards.push(Pasteboard::named(name));
            self.boards.len() - 1
        })
    }

    pub fn unique(&mut self) -> usize {
        let name = format!("com.apple.UIKit.pboard.unique.{}", self.boards.len());
        self.boards.push(Pasteboard::named(&name));
        self.boards.len() - 1
    }

    /// The pasteboard at `index` before the app reads it. With host sync on,
    /// new text on the host clipboard replaces the general pasteboard's items.
    pub fn read(&mut self, index: usize) -> &Pasteboard {
        if index == 0
            && self.syncing()
            && let Some(host) = self.host()
        {
            let text = host.text();
            if text != self.host_seen {
                self.host_seen = text.clone();
                if let Some(text) = text
                    && self.boards[0].string().as_deref() != Some(text.as_str())
                {
                    self.boards[0].set_strings(vec![text]);
                }
            }
        }
        &self.boards[index.min(self.boards.len() - 1)]
    }

    /// Changes the pasteboard at `index`; with host sync on, the general
    /// pasteboard's text goes to the host clipboard. Returns the change count.
    pub fn write(&mut self, index: usize, change: impl FnOnce(&mut Pasteboard) -> i64) -> i64 {
        let index = index.min(self.boards.len() - 1);
        let count = change(&mut self.boards[index]);
        if index == 0 && self.syncing() {
            let text = self.boards[0].string();
            if let Some(text) = text
                && let Some(host) = self.host()
            {
                host.set_text(&text);
                self.host_seen = Some(text);
            }
        }
        count
    }

    fn host(&mut self) -> Option<&mut (dyn HostClipboard + 'static)> {
        if self.host.is_none() && !self.host_failed {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.host = Some(Box::new(DesktopClipboard(clipboard))),
                Err(error) => {
                    eprintln!("Pasteboard: can't open the host clipboard: {error}");
                    self.host_failed = true;
                }
            }
        }
        self.host.as_deref_mut()
    }
}

/// What the pasteboard messages need from the guest: property list values
/// of its objects, and new objects for values.
pub trait PasteboardGuest {
    fn value(&self, object: u64) -> Option<plist::Value>;
    fn object(&mut self, value: &plist::Value) -> Result<u64, String>;
}

/// A message's result and whether it changed the pasteboard.
pub struct Reply {
    pub value: u64,
    pub changed: bool,
}

/// Handles a `UIPasteboard` instance message for the pasteboard at `index`.
/// `x` holds the arguments from x2 on. Returns `None` for selectors the
/// simulator doesn't implement.
pub fn message(
    boards: &mut Pasteboards,
    index: usize,
    selector: &[u8],
    x: [u64; 3],
    guest: &mut dyn PasteboardGuest,
) -> Result<Option<Reply>, String> {
    let read = |value: u64| Ok(Some(Reply { value, changed: false }));
    let strings_of = |guest: &dyn PasteboardGuest, object: u64| -> Vec<String> {
        match guest.value(object) {
            Some(plist::Value::Array(items)) => {
                items.into_iter().filter_map(|item| item.into_string()).collect()
            }
            _ => Vec::new(),
        }
    };
    let items_of = |guest: &dyn PasteboardGuest, object: u64| -> Vec<Item> {
        let Some(plist::Value::Array(items)) = guest.value(object) else {
            return Vec::new();
        };
        items
            .into_iter()
            .filter_map(plist::Value::into_dictionary)
            .map(|entries| {
                entries
                    .into_iter()
                    .filter_map(|(kind, value)| Some((kind, value_text(value)?)))
                    .collect::<Item>()
            })
            .filter(|item| !item.is_empty())
            .collect()
    };
    let string_object = |guest: &mut dyn PasteboardGuest, text: Option<String>| match text {
        Some(text) => guest.object(&plist::Value::String(text)),
        None => Ok(0),
    };
    let new_items = match selector {
        b"string" => {
            let text = boards.read(index).string();
            return read(string_object(guest, text)?);
        }
        b"strings" => {
            let strings = boards.read(index).strings();
            if strings.is_empty() {
                return read(0);
            }
            let array = plist::Value::Array(strings.into_iter().map(plist::Value::String).collect());
            return read(guest.object(&array)?);
        }
        b"hasStrings" => return read(u64::from(!boards.read(index).strings().is_empty())),
        b"numberOfItems" => return read(boards.read(index).items().len() as u64),
        b"changeCount" => return read(boards.read(index).change_count() as u64),
        b"name" => {
            let name = boards.read(index).name.clone();
            return read(string_object(guest, Some(name))?);
        }
        b"items" => {
            let items = boards.read(index).items().to_vec();
            let array = plist::Value::Array(
                items
                    .into_iter()
                    .map(|item| {
                        plist::Value::Dictionary(
                            item.into_iter().map(|(kind, text)| (kind, plist::Value::String(text))).collect(),
                        )
                    })
                    .collect(),
            );
            return read(guest.object(&array)?);
        }
        b"pasteboardTypes" => {
            let types = boards.read(index).types();
            let array = plist::Value::Array(types.into_iter().map(plist::Value::String).collect());
            return read(guest.object(&array)?);
        }
        b"containsPasteboardTypes:" => {
            let wanted = strings_of(guest, x[0]);
            let types = boards.read(index).types();
            return read(u64::from(wanted.iter().any(|kind| types.contains(kind))));
        }
        b"valueForPasteboardType:" | b"dataForPasteboardType:" => {
            let Some(plist::Value::String(kind)) = guest.value(x[0]) else {
                return read(0);
            };
            let value = boards.read(index).value(&kind);
            return read(match value {
                Some(text) if selector == b"dataForPasteboardType:" => {
                    guest.object(&plist::Value::Data(text.into_bytes()))?
                }
                text => string_object(guest, text)?,
            });
        }
        b"hasURLs" | b"hasImages" | b"hasColors" | b"URL" | b"URLs" | b"image" | b"images"
        | b"color" | b"colors" | b"itemProviders" => return read(0),
        b"isPersistent" => return read(1),
        b"setPersistent:" | b"setItemProviders:" | b"setItemProviders:localOnly:expirationDate:" => {
            return read(0);
        }
        b"setString:" => match guest.value(x[0]) {
            Some(plist::Value::String(text)) => vec![text_item(text)],
            _ => Vec::new(),
        },
        b"setStrings:" => strings_of(guest, x[0]).into_iter().map(text_item).collect(),
        b"setItems:" | b"setItems:options:" => items_of(guest, x[0]),
        b"addItems:" => {
            let items = items_of(guest, x[0]);
            boards.write(index, |board| board.add_items(items));
            return Ok(Some(Reply { value: 0, changed: true }));
        }
        b"setValue:forPasteboardType:" | b"setData:forPasteboardType:" => {
            let (Some(value), Some(plist::Value::String(kind))) = (guest.value(x[0]), guest.value(x[1]))
            else {
                return read(0);
            };
            match value_text(value) {
                Some(text) => vec![Item::from([(kind, text)])],
                None => return read(0),
            }
        }
        _ => return Ok(None),
    };
    boards.write(index, |board| board.set_items(new_items));
    Ok(Some(Reply { value: 0, changed: true }))
}

/// The text of a pasteboard value: a string, or UTF-8 data.
fn value_text(value: plist::Value) -> Option<String> {
    match value {
        plist::Value::String(text) => Some(text),
        plist::Value::Data(bytes) => String::from_utf8(bytes).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct FakeHost(Rc<RefCell<Option<String>>>);

    impl HostClipboard for FakeHost {
        fn text(&mut self) -> Option<String> {
            self.0.borrow().clone()
        }

        fn set_text(&mut self, text: &str) {
            *self.0.borrow_mut() = Some(text.to_owned());
        }
    }

    #[test]
    fn general_pasteboard_keeps_strings_and_counts_changes() {
        let mut boards = Pasteboards::new(Some("seeded".into()));
        boards.sync = Some(false);
        assert_eq!(boards.read(0).string().as_deref(), Some("seeded"));
        assert_eq!(boards.read(0).change_count(), 1);
        let count = boards.write(0, |board| board.set_strings(vec!["a".into(), "b".into()]));
        assert_eq!(count, 2);
        assert_eq!(boards.read(0).strings(), ["a", "b"]);
        assert_eq!(boards.read(0).types(), [TEXT_TYPES[0]]);
        boards.write(0, |board| board.set_items(Vec::new()));
        assert_eq!(boards.read(0).string(), None);
    }

    /// Guest objects as a list of property list values.
    #[derive(Default)]
    struct FakeGuest(Vec<plist::Value>);

    impl PasteboardGuest for FakeGuest {
        fn value(&self, object: u64) -> Option<plist::Value> {
            object.checked_sub(1).and_then(|index| self.0.get(index as usize)).cloned()
        }

        fn object(&mut self, value: &plist::Value) -> Result<u64, String> {
            self.0.push(value.clone());
            Ok(self.0.len() as u64)
        }
    }

    #[test]
    fn messages_read_and_write_items() {
        let mut boards = Pasteboards::new(None);
        boards.sync = Some(false);
        let mut guest = FakeGuest::default();
        let send = |boards: &mut Pasteboards, guest: &mut FakeGuest, selector: &[u8], x| {
            message(boards, 0, selector, x, guest).unwrap().unwrap()
        };
        assert_eq!(send(&mut boards, &mut guest, b"string", [0; 3]).value, 0);
        assert_eq!(send(&mut boards, &mut guest, b"hasStrings", [0; 3]).value, 0);
        let text = guest.object(&plist::Value::String("copied".into())).unwrap();
        let reply = send(&mut boards, &mut guest, b"setString:", [text, 0, 0]);
        assert!(reply.changed);
        let string = send(&mut boards, &mut guest, b"string", [0; 3]).value;
        assert_eq!(guest.value(string), Some(plist::Value::String("copied".into())));
        assert_eq!(send(&mut boards, &mut guest, b"changeCount", [0; 3]).value, 1);
        let items = send(&mut boards, &mut guest, b"items", [0; 3]).value;
        let Some(plist::Value::Array(items)) = guest.value(items) else { panic!() };
        assert_eq!(items[0].as_dictionary().unwrap().get(TEXT_TYPES[0]).unwrap().as_string(), Some("copied"));
        let item = plist::Value::Dictionary(
            [("public.html".to_owned(), plist::Value::String("<b>x</b>".into()))].into_iter().collect(),
        );
        let array = guest.object(&plist::Value::Array(vec![item])).unwrap();
        send(&mut boards, &mut guest, b"setItems:", [array, 0, 0]);
        assert_eq!(send(&mut boards, &mut guest, b"hasStrings", [0; 3]).value, 0);
        assert_eq!(send(&mut boards, &mut guest, b"numberOfItems", [0; 3]).value, 1);
        let kind = guest.object(&plist::Value::String("public.html".into())).unwrap();
        let value = send(&mut boards, &mut guest, b"valueForPasteboardType:", [kind, 0, 0]).value;
        assert_eq!(guest.value(value), Some(plist::Value::String("<b>x</b>".into())));
        assert!(message(&mut boards, 0, b"bogus", [0; 3], &mut guest).unwrap().is_none());
    }

    #[test]
    fn named_pasteboards_are_separate() {
        let mut boards = Pasteboards::new(None);
        boards.sync = Some(false);
        assert_eq!(boards.named("missing", false), None);
        let find = boards.named("find", true).unwrap();
        assert_eq!(boards.named("find", false), Some(find));
        assert_eq!(boards.named(GENERAL_NAME, false), Some(0));
        boards.write(find, |board| board.set_strings(vec!["x".into()]));
        assert_eq!(boards.read(0).string(), None);
        assert_ne!(boards.unique(), find);
    }

    #[test]
    fn host_sync_follows_the_host_clipboard() {
        let host = Rc::new(RefCell::new(Some("from host".to_owned())));
        let mut boards = Pasteboards::with_host(Box::new(FakeHost(host.clone())));
        // Sync is off: the host clipboard stays apart.
        assert_eq!(boards.read(0).string(), None);
        boards.sync = Some(true);
        assert_eq!(boards.read(0).string().as_deref(), Some("from host"));
        let count = boards.read(0).change_count();
        // Reading again without a host change changes nothing.
        assert_eq!(boards.read(0).change_count(), count);
        boards.write(0, |board| board.set_strings(vec!["from app".into()]));
        assert_eq!(host.borrow().as_deref(), Some("from app"));
        assert_eq!(boards.read(0).change_count(), count + 1);
    }
}
