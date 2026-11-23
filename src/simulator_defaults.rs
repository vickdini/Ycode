//! `NSUserDefaults` preference domains.
//!
//! Each domain (the app's bundle identifier or a suite name) is a property list
//! dictionary. Like cfprefsd, the store keeps each domain in the app container as
//! `Library/Preferences/<domain>.plist` (a binary property list), loading it on first
//! use and saving it after every change. The container is in memory unless
//! `YCODE_APP_CONTAINER` mirrors it to a host folder, so preferences survive a restart
//! only then. Registered defaults (`registerDefaults:`) are never saved.

use std::collections::BTreeMap;

use crate::simulator_container::{CONTAINER_ROOT, Container};

/// Longest domain name the store accepts; it becomes a file name.
const MAX_DOMAIN_BYTES: usize = 200;

#[derive(Default)]
pub struct UserDefaults {
    domains: BTreeMap<String, plist::Dictionary>,
    registered: plist::Dictionary,
}

/// Guest path of a domain's property list.
pub fn preferences_path(domain: &str) -> String {
    format!("{CONTAINER_ROOT}/Library/Preferences/{domain}.plist")
}

fn check_domain(domain: &str) -> Result<(), String> {
    if domain.is_empty()
        || domain.len() > MAX_DOMAIN_BYTES
        || domain.contains('/')
        || domain.starts_with('.')
    {
        return Err(format!(
            "Unsupported NSUserDefaults domain name {domain:?}."
        ));
    }
    Ok(())
}

impl UserDefaults {
    /// The persistent domain, loaded from the container the first time.
    fn domain(&mut self, container: &Container, domain: &str) -> &mut plist::Dictionary {
        self.domains.entry(domain.to_owned()).or_insert_with(|| {
            container
                .read_file(&preferences_path(domain))
                .and_then(|bytes| plist::Value::from_reader(std::io::Cursor::new(bytes)).ok())
                .and_then(plist::Value::into_dictionary)
                .unwrap_or_default()
        })
    }

    fn save(&self, container: &mut Container, domain: &str) -> Result<(), String> {
        let mut bytes = Vec::new();
        let values = self.domains.get(domain).cloned().unwrap_or_default();
        plist::Value::Dictionary(values)
            .to_writer_binary(&mut bytes)
            .map_err(|error| format!("Could not encode preferences for {domain}: {error}"))?;
        container
            .write_file(&preferences_path(domain), &bytes)
            .map_err(|errno| format!("Could not save preferences for {domain} (errno {errno})."))
    }

    /// `objectForKey:`: the persistent domain, then the registered defaults.
    pub fn get(&mut self, container: &Container, domain: &str, key: &str) -> Option<plist::Value> {
        check_domain(domain).ok()?;
        if let Some(value) = self.domain(container, domain).get(key) {
            return Some(value.clone());
        }
        self.registered.get(key).cloned()
    }

    /// `setObject:forKey:`, or `removeObjectForKey:` when `value` is `None`.
    pub fn set(
        &mut self,
        container: &mut Container,
        domain: &str,
        key: &str,
        value: Option<plist::Value>,
    ) -> Result<(), String> {
        check_domain(domain)?;
        let values = self.domain(container, domain);
        let changed = match value {
            Some(value) => values.insert(key.to_owned(), value.clone()) != Some(value),
            None => values.remove(key).is_some(),
        };
        if changed {
            self.save(container, domain)?;
        }
        Ok(())
    }

    /// `persistentDomainForName:`: a copy of the domain, or `None` when it is empty.
    pub fn persistent_domain(
        &mut self,
        container: &Container,
        domain: &str,
    ) -> Option<plist::Dictionary> {
        check_domain(domain).ok()?;
        let values = self.domain(container, domain);
        (!values.is_empty()).then(|| values.clone())
    }

    /// `setPersistentDomain:forName:`, or `removePersistentDomainForName:` for `None`.
    pub fn set_persistent_domain(
        &mut self,
        container: &mut Container,
        domain: &str,
        values: Option<plist::Dictionary>,
    ) -> Result<(), String> {
        check_domain(domain)?;
        self.domains
            .insert(domain.to_owned(), values.unwrap_or_default());
        self.save(container, domain)
    }

    /// `registerDefaults:`: fallback values that are never saved.
    pub fn register(&mut self, values: plist::Dictionary) {
        for (key, value) in values {
            self.registered.insert(key, value);
        }
    }

    /// `dictionaryRepresentation`: the registered defaults overlaid with the domain.
    pub fn representation(&mut self, container: &Container, domain: &str) -> plist::Dictionary {
        let mut values = self.registered.clone();
        if check_domain(domain).is_ok() {
            for (key, value) in self.domain(container, domain).clone() {
                values.insert(key, value);
            }
        }
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOMAIN: &str = "dev.ycode.fixture";

    #[test]
    fn values_persist_in_the_container_preferences_plist() {
        let mut container = Container::new();
        let mut defaults = UserDefaults::default();
        assert_eq!(defaults.get(&container, DOMAIN, "name"), None);
        assert_eq!(defaults.persistent_domain(&container, DOMAIN), None);

        defaults
            .set(&mut container, DOMAIN, "name", Some("Ycode".into()))
            .unwrap();
        defaults
            .set(&mut container, DOMAIN, "answer", Some(42.into()))
            .unwrap();
        defaults
            .set(&mut container, DOMAIN, "gone", Some(true.into()))
            .unwrap();
        defaults.set(&mut container, DOMAIN, "gone", None).unwrap();
        assert_eq!(
            defaults.get(&container, DOMAIN, "answer"),
            Some(plist::Value::Integer(42.into()))
        );

        // A new store, as after a restart, reads the saved property list.
        let bytes = container
            .read_file(&preferences_path(DOMAIN))
            .unwrap()
            .to_vec();
        assert!(bytes.starts_with(b"bplist00"));
        let mut restarted = UserDefaults::default();
        let domain = restarted.persistent_domain(&container, DOMAIN).unwrap();
        assert_eq!(domain.len(), 2);
        assert_eq!(
            domain.get("name").and_then(plist::Value::as_string),
            Some("Ycode")
        );
        assert_eq!(restarted.get(&container, DOMAIN, "gone"), None);
    }

    #[test]
    fn registered_defaults_are_fallbacks_and_suites_are_separate() {
        let mut container = Container::new();
        let mut defaults = UserDefaults::default();
        let mut registered = plist::Dictionary::new();
        registered.insert("theme".into(), "light".into());
        registered.insert("volume".into(), 3.into());
        defaults.register(registered);
        defaults
            .set(&mut container, DOMAIN, "theme", Some("dark".into()))
            .unwrap();
        assert_eq!(
            defaults.get(&container, DOMAIN, "theme"),
            Some("dark".into())
        );
        assert_eq!(
            defaults.get(&container, "group.dev.ycode", "theme"),
            Some("light".into())
        );
        let all = defaults.representation(&container, DOMAIN);
        assert_eq!(all.get("theme"), Some(&"dark".into()));
        assert_eq!(all.get("volume"), Some(&3.into()));
        // Registered values are not part of the persistent domain.
        assert_eq!(
            defaults
                .persistent_domain(&container, DOMAIN)
                .unwrap()
                .len(),
            1
        );
        defaults
            .set_persistent_domain(&mut container, DOMAIN, None)
            .unwrap();
        assert_eq!(defaults.persistent_domain(&container, DOMAIN), None);
        assert!(
            defaults
                .set(&mut container, "../escape", "x", Some(1.into()))
                .is_err()
        );
    }
}
