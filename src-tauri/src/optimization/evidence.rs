//! Observation-only verification v1. No repository operations, execution or persistent storage.
//! The integrator supplies authenticated policy, runs and approvals separately from the wire.

use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|s| s.len() == 64 && hex(s))
}

fn nonempty(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

/// Both identifiers come from the caller's local security context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope<'a> {
    pub project: &'a str,
    pub trust_domain: &'a str,
}

impl Scope<'_> {
    fn valid(self) -> bool {
        nonempty(self.project) && nonempty(self.trust_domain)
    }

    /// Bind independently authenticated document bytes to this namespace.
    pub fn binding(self, document: &[u8]) -> String {
        sha256(
            json!([self.project, self.trust_domain, sha256(document)])
                .to_string()
                .as_bytes(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobError {
    Invalid,
    Limit,
    Unavailable,
}

/// T19 adapter. Keys are opaque, scoped cache references. Serialize inventory through
/// replacement per scope. Eviction drops only cache references, never user artifacts.
pub trait BlobStore {
    /// Complete least-recently-used first inventory. Return Limit instead of truncating.
    fn inventory(
        &mut self,
        scope: Scope<'_>,
        limit: usize,
    ) -> Result<Vec<(String, u64)>, BlobError>;

    /// Read at most size bytes, reject longer values and refresh recency on success.
    fn read(
        &mut self,
        scope: Scope<'_>,
        digest: &str,
        size: u64,
    ) -> Result<Option<Vec<u8>>, BlobError>;

    /// Atomically install as most recent and evict. On interruption preserve the old state.
    fn replace(
        &mut self,
        scope: Scope<'_>,
        digest: &str,
        bytes: &[u8],
        evict: &[&str],
    ) -> Result<(), BlobError>;
}

/// Trusted estimates for retrieving and checking all required outputs of one check.
#[derive(Clone, Copy)]
pub struct Cost {
    pub read_ms: u64,
    pub verify_ms: u64,
    pub recompute_ms: u64,
}

impl Cost {
    pub fn worth_reusing(self) -> bool {
        self.read_ms
            .checked_add(self.verify_ms)
            .is_some_and(|ms| ms < self.recompute_ms)
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    pub corrupt: u64,
    pub evicted: u64,
    pub skipped: u64,
}

/// Per-scope limits. Hits and misses count verified reads and failed reads respectively.
pub struct BlobCache<S> {
    store: S,
    max_entries: usize,
    max_bytes: u64,
    stats: Stats,
}

impl<S: BlobStore> BlobCache<S> {
    pub fn new(store: S, max_entries: usize, max_bytes: u64) -> Self {
        Self {
            store,
            max_entries,
            max_bytes,
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn put(&mut self, scope: Scope<'_>, key: &str, bytes: &[u8]) -> Result<(), BlobError> {
        if !scope.valid() || !digest(key) {
            return Err(BlobError::Invalid);
        }
        let size = bytes.len() as u64;
        if self.max_entries == 0 || size > self.max_bytes {
            return Err(BlobError::Limit);
        }
        if sha256(bytes) != key {
            return Err(BlobError::Invalid);
        }
        let mut entries = self.store.inventory(scope, self.max_entries)?;
        if entries.len() > self.max_entries {
            return Err(BlobError::Limit);
        }
        let mut seen = BTreeSet::new();
        for (id, _) in &entries {
            if !digest(id) || !seen.insert(id) {
                return Err(BlobError::Invalid);
            }
        }
        entries.retain(|(id, _)| id != key);
        let mut used: u128 = entries.iter().map(|(_, n)| u128::from(*n)).sum();
        let mut evict = Vec::new();
        for (id, n) in &entries {
            if entries.len() - evict.len() < self.max_entries
                && used <= u128::from(self.max_bytes - size)
            {
                break;
            }
            used -= u128::from(*n);
            evict.push(id.as_str());
        }
        self.store.replace(scope, key, bytes, &evict)?;
        self.stats.evicted += evict.len() as u64;
        Ok(())
    }

    /// Always rehash returned bytes. A cache hit conveys no authority.
    pub fn get(&mut self, scope: Scope<'_>, key: &str, size: u64) -> Option<Vec<u8>> {
        if scope.valid() && digest(key) && size <= self.max_bytes && self.max_entries != 0 {
            if let Ok(Some(bytes)) = self.store.read(scope, key, size) {
                if bytes.len() as u64 == size && sha256(&bytes) == key {
                    self.stats.hits += 1;
                    return Some(bytes);
                }
                self.stats.corrupt += 1;
            }
        }
        self.stats.misses += 1;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const SCOPE: Scope<'static> = Scope {
        project: "one",
        trust_domain: "trusted",
    };
    const OTHER: Scope<'static> = Scope {
        project: "two",
        ..SCOPE
    };
    const UNTRUSTED: Scope<'static> = Scope {
        trust_domain: "untrusted",
        ..SCOPE
    };

    type Entries = Vec<(String, Vec<u8>)>;
    #[derive(Default)]
    struct Memory {
        data: BTreeMap<(String, String), Entries>,
        interrupt: bool,
    }

    impl Memory {
        fn entries(&mut self, scope: Scope<'_>) -> &mut Entries {
            self.data
                .entry((scope.project.into(), scope.trust_domain.into()))
                .or_default()
        }
    }

    impl BlobStore for Memory {
        fn inventory(
            &mut self,
            scope: Scope<'_>,
            limit: usize,
        ) -> Result<Vec<(String, u64)>, BlobError> {
            let entries = self.entries(scope);
            if entries.len() > limit {
                return Err(BlobError::Limit);
            }
            Ok(entries
                .iter()
                .map(|(k, v)| (k.clone(), v.len() as u64))
                .collect())
        }

        fn read(
            &mut self,
            scope: Scope<'_>,
            key: &str,
            size: u64,
        ) -> Result<Option<Vec<u8>>, BlobError> {
            if self.interrupt {
                return Err(BlobError::Unavailable);
            }
            let entries = self.entries(scope);
            let Some(i) = entries.iter().position(|(k, _)| k == key) else {
                return Ok(None);
            };
            if entries[i].1.len() as u64 > size {
                return Err(BlobError::Invalid);
            }
            let entry = entries.remove(i);
            let bytes = entry.1.clone();
            entries.push(entry);
            Ok(Some(bytes))
        }

        fn replace(
            &mut self,
            scope: Scope<'_>,
            key: &str,
            bytes: &[u8],
            evict: &[&str],
        ) -> Result<(), BlobError> {
            let mut next = self.entries(scope).clone();
            next.retain(|(k, _)| k != key && !evict.contains(&k.as_str()));
            next.push((key.into(), bytes.to_vec()));
            if self.interrupt {
                return Err(BlobError::Unavailable);
            }
            *self.entries(scope) = next;
            Ok(())
        }
    }

    fn cache() -> BlobCache<Memory> {
        BlobCache::new(Memory::default(), 2, 5)
    }

    #[test]
    fn scope_size_and_digest_are_all_required() {
        let mut c = cache();
        let key = sha256(b"abc");
        assert_eq!(
            key,
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(c.put(SCOPE, &key, b"bad"), Err(BlobError::Invalid));
        c.put(SCOPE, &key, b"abc").unwrap();
        assert_eq!(c.get(OTHER, &key, 3), None);
        assert_eq!(c.get(UNTRUSTED, &key, 3), None);
        assert_eq!(c.get(SCOPE, &key, 4), None);
        c.store.entries(SCOPE)[0].1[0] ^= 1;
        assert_eq!(c.get(SCOPE, &key, 3), None);
        assert_eq!(c.stats().corrupt, 2);
        assert_eq!(c.stats().misses, 4);
        assert_eq!(c.stats().hits, 0);
    }

    #[test]
    fn eviction_is_bounded_scoped_and_atomic() {
        let mut c = cache();
        let (a, b, d) = (sha256(b"aa"), sha256(b"b"), sha256(b"dd"));
        c.put(OTHER, &a, b"aa").unwrap();
        c.put(SCOPE, &a, b"aa").unwrap();
        c.put(SCOPE, &a, b"aa").unwrap();
        c.put(SCOPE, &b, b"b").unwrap();
        assert!(c.get(SCOPE, &a, 2).is_some());
        let before = c.store.data.clone();
        c.store.interrupt = true;
        assert_eq!(c.put(SCOPE, &d, b"dd"), Err(BlobError::Unavailable));
        assert!(c.get(SCOPE, &a, 2).is_none());
        assert_eq!(c.store.data, before);
        assert_eq!(c.stats().evicted, 0);
        c.store.interrupt = false;
        c.put(SCOPE, &d, b"dd").unwrap();
        assert_eq!(c.stats().evicted, 1);
        assert!(c.get(SCOPE, &b, 1).is_none());
        assert!(c.get(SCOPE, &a, 2).is_some());
        assert_eq!(
            c.put(SCOPE, &sha256(b"123456"), b"123456"),
            Err(BlobError::Limit)
        );
        c.put(SCOPE, &sha256(b"12345"), b"12345").unwrap();
        assert_eq!(c.stats().evicted, 3);
        assert!(c.get(OTHER, &a, 2).is_some());
    }

    #[test]
    fn reuse_must_be_strictly_cheaper() {
        let cost = Cost {
            read_ms: 2,
            verify_ms: 3,
            recompute_ms: 6,
        };
        assert!(cost.worth_reusing());
        for read_ms in [3, 4, u64::MAX] {
            assert!(!Cost { read_ms, ..cost }.worth_reusing());
        }
    }

    #[test]
    fn measure_blob_reads() {
        let bytes = vec![42; 16 * 1024];
        let key = sha256(&bytes);
        let mut c = BlobCache::new(Memory::default(), 1, bytes.len() as u64);
        c.put(SCOPE, &key, &bytes).unwrap();
        for scope in [SCOPE, OTHER] {
            let start = Instant::now();
            for _ in 0..256 {
                std::hint::black_box(c.get(scope, &key, bytes.len() as u64));
            }
            eprintln!(
                "256 reads of 16 KiB in {:?}, cumulative {:?}",
                start.elapsed(),
                c.stats()
            );
        }
        assert_eq!((c.stats().hits, c.stats().misses), (256, 256));
    }
}
