//! Keys the person typed in, kept in the desktop's encrypted password store (Secret Service). Never in a file or a log.
use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::Path;
use std::collections::HashMap;
use std::time::Duration;

const NAME: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const ITEM: &str = "org.freedesktop.Secret.Item";
type Secret = (Path<'static>, Vec<u8>, Vec<u8>, String);

fn labels(which: &str) -> HashMap<String, String> {
    [("application".to_string(), "spicerack".to_string()), ("key".to_string(), which.to_string())].into()
}

struct Store {
    bus: Connection,
    session: Path<'static>,
}

impl Store {
    fn open() -> Result<Store, dbus::Error> {
        let bus = Connection::new_session()?;
        let (_, session): (Variant<Box<dyn RefArg>>, Path<'static>) =
            bus.with_proxy(NAME, ROOT, Duration::from_secs(5)).method_call(SERVICE, "OpenSession", ("plain", Variant("")))?;
        Ok(Store { bus, session })
    }
    /// The matching entries that are unlocked.
    fn find(&self, which: &str) -> Result<Vec<Path<'static>>, dbus::Error> {
        let (open, _locked): (Vec<Path<'static>>, Vec<Path<'static>>) =
            self.bus.with_proxy(NAME, ROOT, Duration::from_secs(5)).method_call(SERVICE, "SearchItems", (labels(which),))?;
        Ok(open)
    }
}

pub fn get(which: &str) -> Option<String> {
    let s = Store::open().ok()?;
    let item = s.find(which).ok()?.into_iter().next()?;
    let ((_, _, value, _),): (Secret,) = s.bus.with_proxy(NAME, item, Duration::from_secs(5)).method_call(ITEM, "GetSecret", (s.session.clone(),)).ok()?;
    String::from_utf8(value).ok().filter(|v| !v.is_empty())
}

/// Saves a key, or removes it when it is empty. Only the settings window does this.
#[allow(dead_code)]
pub fn set(which: &str, value: &str) -> Result<(), String> {
    let s = Store::open().map_err(|_| "the password store is not running".to_string())?;
    let wait = Duration::from_secs(30);
    if value.is_empty() {
        for item in s.find(which).map_err(|e| e.to_string())? {
            let _: (Path,) = s.bus.with_proxy(NAME, item, wait).method_call(ITEM, "Delete", ()).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let mut about = PropMap::new();
    about.insert(format!("{ITEM}.Label"), Variant(Box::new(format!("SpiceRack {which} key"))));
    about.insert(format!("{ITEM}.Attributes"), Variant(Box::new(labels(which))));
    let secret: Secret = (s.session.clone(), vec![], value.as_bytes().to_vec(), "text/plain".into());
    let (item, _prompt): (Path<'static>, Path<'static>) = s
        .bus
        .with_proxy(NAME, "/org/freedesktop/secrets/aliases/default", wait)
        .method_call("org.freedesktop.Secret.Collection", "CreateItem", (about, secret, true))
        .map_err(|e| e.to_string())?;
    if &*item == "/" { Err("the password store is locked, log out and in again".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    /// Uses the real password store with a throwaway name: cargo test -- --ignored
    #[test]
    #[ignore]
    fn saves_reads_and_removes() {
        super::set("selftest", "not a key").unwrap();
        assert_eq!(super::get("selftest").as_deref(), Some("not a key"));
        super::set("selftest", "").unwrap();
        assert_eq!(super::get("selftest"), None);
    }
}
