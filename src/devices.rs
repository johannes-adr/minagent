//! Voice devices: a Raspberry Pi with a screen, say, that talks to one agent through
//! `/api/talk`. Each has a name, the agent it talks to and a token; like a hook's, the token
//! is shown once and stored only as a hash (`devices.json` next to the settings file). A
//! device token opens `/api/talk` and nothing else.

use crate::config::write_private;
use crate::hooks::{hash, token_matches, valid_name};
use rig_core::serde_json::{self, Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE: &str = "devices.json";

/// The devices file next to the settings file.
pub fn path_for(config: &Path) -> PathBuf {
    config.with_file_name(FILE)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub agent: String,
    /// SHA-256 of the token, hex.
    pub token_hash: String,
    /// Unix time of its creation.
    pub created: u64,
}

impl Device {
    /// Whether `token` is this device's, compared in constant time.
    pub fn check_token(&self, token: &str) -> bool {
        token_matches(&self.token_hash, token)
    }

    /// What the page may see: everything but the token's hash.
    pub fn to_public(&self) -> Value {
        json!({"name": self.name, "agent": self.agent, "created": self.created})
    }

    fn to_json(&self) -> Value {
        let mut value = self.to_public();
        value["token_hash"] = json!(self.token_hash);
        value
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            name: value["name"].as_str()?.to_owned(),
            agent: value["agent"].as_str()?.to_owned(),
            token_hash: value["token_hash"].as_str()?.to_owned(),
            created: value["created"].as_u64().unwrap_or_default(),
        })
    }
}

/// All devices, kept in sync with the file.
pub struct Devices {
    path: PathBuf,
    devices: Vec<Device>,
}

impl Devices {
    /// A missing file means no devices.
    pub fn load(path: PathBuf) -> Result<Self, String> {
        let devices = match std::fs::read(&path) {
            Ok(bytes) => {
                let value: Value =
                    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
                value["devices"].as_array().map(|a| a.iter().filter_map(Device::from_json).collect()).unwrap_or_default()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Self { path, devices })
    }

    fn save(&self) -> Result<(), String> {
        let value = json!({"devices": self.devices.iter().map(Device::to_json).collect::<Vec<_>>()});
        let mut bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        write_private(&self.path, &bytes)
    }

    pub fn list(&self) -> &[Device] {
        &self.devices
    }

    pub fn get(&self, name: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.name == name)
    }

    /// The device `token` belongs to. Every device is compared, so the time does not tell
    /// which one came close.
    pub fn find(&self, token: &str) -> Option<&Device> {
        let mut found = None;
        for device in &self.devices {
            if device.check_token(token) {
                found = Some(device);
            }
        }
        found
    }

    /// Adds a device talking to `agent`, with `token` (shown once; only its hash is kept).
    pub fn create(&mut self, name: &str, agent: &str, token: &str) -> Result<Device, String> {
        if !valid_name(name) {
            return Err("the name may have lowercase letters, digits, - and _ (at most 40)".into());
        }
        if self.get(name).is_some() {
            return Err("a device with this name exists".into());
        }
        let created = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let device = Device { name: name.to_owned(), agent: agent.to_owned(), token_hash: hash(token), created };
        self.devices.push(device.clone());
        if let Err(e) = self.save() {
            self.devices.pop();
            return Err(e);
        }
        Ok(device)
    }

    /// Gives `name` a new token (the old one stops working).
    pub fn renew(&mut self, name: &str, token: &str) -> Result<(), String> {
        let device = self.devices.iter_mut().find(|d| d.name == name).ok_or("no such device")?;
        let old = std::mem::replace(&mut device.token_hash, hash(token));
        if let Err(e) = self.save() {
            self.devices.iter_mut().find(|d| d.name == name).unwrap().token_hash = old;
            return Err(e);
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        let previous = self.devices.clone();
        self.devices.retain(|d| d.name != name);
        if self.devices.len() == previous.len() {
            return Err("no such device".into());
        }
        if let Err(e) = self.save() {
            self.devices = previous;
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_devices_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(FILE)
    }

    #[test]
    fn devices_are_created_found_by_token_and_stored_as_hashes() {
        let path = temp("create");
        let mut devices = Devices::load(path.clone()).unwrap();
        assert!(devices.list().is_empty());
        let kitchen = devices.create("kitchen", "haushalt", "secret-1").unwrap();
        devices.create("hall", "default", "secret-2").unwrap();
        assert_eq!(devices.find("secret-1"), Some(&kitchen));
        assert_eq!(devices.find("secret-2").map(|d| d.name.as_str()), Some("hall"));
        assert!(devices.find("secret-3").is_none() && devices.find("").is_none());
        // The file has hashes, never the tokens; the page's form has neither.
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains("secret-1") && file.contains(&hash("secret-1")));
        assert!(kitchen.to_public().get("token_hash").is_none());
        #[cfg(unix)]
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // A restart finds the same devices.
        let again = Devices::load(path).unwrap();
        assert_eq!(again.list(), devices.list());
        assert!(again.find("secret-1").is_some());
    }

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn names_are_checked_and_unique() {
        let mut devices = Devices::load(temp("names")).unwrap();
        for bad in ["", "Küche", "a b", "-x", &"x".repeat(41)] {
            assert!(devices.create(bad, "default", "t").is_err(), "{bad:?}");
        }
        devices.create("kitchen", "default", "t").unwrap();
        assert!(devices.create("kitchen", "default", "u").unwrap_err().contains("exists"));
        assert_eq!(devices.list().len(), 1);
    }

    #[test]
    fn a_renewed_token_replaces_the_old_one_and_a_removed_device_loses_its_token() {
        let path = temp("renew");
        let mut devices = Devices::load(path.clone()).unwrap();
        devices.create("kitchen", "default", "old").unwrap();
        devices.renew("kitchen", "new").unwrap();
        assert!(devices.find("old").is_none() && devices.find("new").is_some());
        assert!(devices.renew("nobody", "x").is_err());
        devices.remove("kitchen").unwrap();
        assert!(devices.find("new").is_none() && devices.remove("kitchen").is_err());
        assert!(Devices::load(path).unwrap().list().is_empty());
    }

    #[test]
    fn a_failed_write_leaves_the_devices_as_they_were() {
        // The file's directory does not exist, so nothing can be written.
        let mut devices = Devices::load(std::env::temp_dir().join("agent_no_such_dir_x/devices.json")).unwrap();
        assert!(devices.create("kitchen", "default", "t").is_err());
        assert!(devices.list().is_empty());
    }

    #[test]
    fn a_file_that_is_not_json_is_an_error() {
        let path = temp("broken");
        std::fs::write(&path, "nope").unwrap();
        assert!(Devices::load(path).is_err());
    }
}
