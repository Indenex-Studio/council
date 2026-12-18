//! Council Remote: the user's paired devices. Each device holds a random key in a cookie; only its
//! SHA-256 is stored, so the database alone can't be used to sign in.

use super::{now_ms, Store};
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
}

impl Store {
    pub fn add_device(&self, name: &str, key_hash: &str) -> Result<Device> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let name: String = name.chars().take(60).collect();
        self.conn().execute("INSERT INTO remote_devices(id, name, key_hash, created_at, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)", params![id, name, key_hash, now])?;
        Ok(Device { id, name, created_at: now, last_seen: now })
    }

    /// The device holding this key, marking it as seen now.
    pub fn device_by_key(&self, key_hash: &str) -> Result<Option<Device>> {
        let c = self.conn();
        let d = c
            .query_row("SELECT id, name, created_at, last_seen FROM remote_devices WHERE key_hash = ?1", [key_hash], |r| Ok(Device { id: r.get(0)?, name: r.get(1)?, created_at: r.get(2)?, last_seen: r.get(3)? }))
            .optional()?;
        if let Some(d) = &d {
            // Only write when it's been a minute, not on every request.
            if now_ms() - d.last_seen > 60_000 {
                c.execute("UPDATE remote_devices SET last_seen = ?1 WHERE id = ?2", params![now_ms(), d.id])?;
            }
        }
        Ok(d)
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT id, name, created_at, last_seen FROM remote_devices ORDER BY created_at")?;
        let v = q.query_map([], |r| Ok(Device { id: r.get(0)?, name: r.get(1)?, created_at: r.get(2)?, last_seen: r.get(3)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn remove_device(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM remote_devices WHERE id = ?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_round_trip() {
        let s = Store::in_memory().unwrap();
        let d = s.add_device("Phone", "abc").unwrap();
        assert_eq!(s.device_by_key("abc").unwrap().unwrap().id, d.id);
        assert!(s.device_by_key("nope").unwrap().is_none());
        assert!(s.add_device("Again", "abc").is_err(), "keys are unique");
        assert_eq!(s.devices().unwrap().len(), 1);
        s.remove_device(&d.id).unwrap();
        assert!(s.device_by_key("abc").unwrap().is_none());
    }
}
