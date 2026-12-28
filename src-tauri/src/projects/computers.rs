//! Which computer a worker uses, and whether that computer has a free worker slot.
//!
//! Projects share a computer, so its slots (`max_workers`, "Workers at once") are shared by all of
//! them. Computers share nothing: each one has that many slots of its own, and a full or
//! overloaded one never holds work for another, or for the cloud. A project's own limit
//! (`max_parallel`) is the planner's and never counts another project's workers.
use super::{autopilot, status, AppState, Thread};
use crate::devices::{self, DeviceConfig};
use crate::store::Store;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    /// The computer Council runs on.
    Here,
    /// Another computer, by its address: two device names for one address are one computer.
    Device(String),
    /// A provider's cloud. It uses no computer of the user's.
    Cloud,
}

/// Where workers run. The address a worker was started with (`worker_devices`) counts, because it is
/// saved before its folder exists and a changed device setting doesn't move it.
pub(crate) struct Places {
    hosts: HashMap<String, String>,
    devices: Vec<DeviceConfig>,
}

impl Places {
    pub(crate) fn read(st: &AppState) -> Self {
        // Unreadable: the worker's folder still names its device.
        Places { hosts: hosts(&st.store).unwrap_or_default(), devices: st.settings().devices }
    }

    pub(crate) fn of(&self, t: &Thread) -> Place {
        if t.cloud {
            return Place::Cloud;
        }
        place(self.hosts.get(&t.id).map(String::as_str), t.worktree_path.as_deref(), &self.devices)
    }

    /// Workers running at `place` in every project, without `except`.
    pub(crate) fn running(&self, st: &AppState, place: &Place, except: Option<&str>) -> usize {
        st.store.threads(None).unwrap_or_default().iter()
            .filter(|t| t.kind == "worker" && Some(t.id.as_str()) != except && status::RUNNING.contains(&t.status.as_str()) && self.of(t) == *place)
            .count()
    }
}

fn hosts(store: &Store) -> rusqlite::Result<HashMap<String, String>> {
    store.conn().prepare("SELECT thread_id,host FROM worker_devices")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// The computer of a worker that isn't in the cloud, from its saved address or else its folder.
pub(crate) fn place(host: Option<&str>, folder: Option<&str>, devices: &[DeviceConfig]) -> Place {
    let device = folder.and_then(devices::split).map(|(name, _)| name);
    let Some(host) = host.or_else(|| device.map(|n| devices.iter().find(|d| d.name == n).map_or(n, |d| d.host.as_str()))) else {
        return Place::Here;
    };
    // `me@laptop` and `Laptop` are the same computer.
    let host = host.rsplit('@').next().unwrap_or(host).trim_end_matches('.').to_ascii_lowercase();
    if matches!(host.as_str(), "localhost" | "127.0.0.1") {
        return Place::Here;
    }
    Place::Device(host)
}

/// How to name this worker's computer in a sentence.
pub(crate) fn name(t: &Thread) -> String {
    t.worktree_path.as_deref().and_then(devices::split).map_or("this computer".into(), |(d, _)| d.to_owned())
}

/// This worker runs on another computer of the user's.
pub(crate) fn elsewhere(st: &AppState, t: &Thread) -> bool {
    matches!(Places::read(st).of(t), Place::Device(_))
}

/// Every worker slot of this worker's own computer is in use, or promised to a turn of Council's
/// own. Never true for cloud work.
pub(crate) fn full(st: &AppState, t: &Thread) -> bool {
    let places = Places::read(st);
    let place = places.of(t);
    place != Place::Cloud
        && places.running(st, &place, Some(&t.id)) + autopilot::reserved_slots(st, &places, &place) >= st.settings().max_workers as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_is_its_address_not_the_name_of_a_device() {
        let device = |name: &str, host: &str| DeviceConfig { name: name.into(), host: host.into(), ..Default::default() };
        let devices = [device("laptop", "me@Laptop.example"), device("gaming", "laptop.example"), device("self", "me@localhost")];
        let laptop = Place::Device("laptop.example".into());
        assert_eq!(place(None, None, &devices), Place::Here);
        assert_eq!(place(None, Some("/work/tree"), &devices), Place::Here);
        assert_eq!(place(None, Some("@laptop:~/x"), &devices), laptop);
        assert_eq!(place(None, Some("@gaming:~/x"), &devices), laptop, "two names, one computer");
        assert_eq!(place(None, Some("@self:~/x"), &devices), Place::Here);
        // Saved before the folder exists, and kept when the setting changes or goes.
        assert_eq!(place(Some("me@laptop.example"), None, &devices), laptop);
        assert_eq!(place(Some("laptop.example"), Some("@laptop:~/x"), &[device("laptop", "other")]), laptop);
        assert_eq!(place(None, Some("@gone:~/x"), &devices), Place::Device("gone".into()));
    }
}
