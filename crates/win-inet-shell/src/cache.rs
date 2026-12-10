// SPDX-License-Identifier: GPL-3.0-or-later

//! A bounded URL cache index for the WinINet cache services.
//!
//! The store tracks the documented cache-entry types, last-modified and
//! expiry times, access counts and a deterministic least-recently-used bound.
//! It owns no host files: `CommitUrlCacheEntry` in the loader pairs an entry
//! with its synthetic VFS file.

/// Public `*_CACHE_ENTRY` bits from the Windows SDK `wininet.h`.
pub const NORMAL_CACHE_ENTRY: u32 = 0x0000_0001;
pub const STICKY_CACHE_ENTRY: u32 = 0x0000_0004;
pub const COOKIE_CACHE_ENTRY: u32 = 0x0000_1000;
pub const URLHISTORY_CACHE_ENTRY: u32 = 0x0020_0000;

pub const DEFAULT_MAX_ENTRIES: usize = 4_096;
pub const DEFAULT_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_MAX_AGE_SECONDS: i64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    /// The exact URL used as the entry key.
    pub url: String,
    /// Synthetic local file name, for example `C:\\cache\\ABC12345`.
    pub local_file: String,
    pub content_type: String,
    pub last_modified: Option<i64>,
    pub expires: Option<i64>,
    pub last_access: i64,
    pub created: i64,
    pub hits: u32,
    pub size: u64,
    pub flags: u32,
    /// Opaque extra headers a caller committed with the entry.
    pub headers: Vec<(String, String)>,
}

impl CacheEntry {
    pub fn new(url: impl Into<String>, local_file: impl Into<String>, now: i64) -> Self {
        Self {
            url: url.into(),
            local_file: local_file.into(),
            content_type: String::new(),
            last_modified: None,
            expires: None,
            last_access: now,
            created: now,
            hits: 0,
            size: 0,
            flags: NORMAL_CACHE_ENTRY,
            headers: Vec::new(),
        }
    }

    pub fn is_sticky(&self) -> bool {
        self.flags & STICKY_CACHE_ENTRY != 0
    }

    pub fn is_cookie(&self) -> bool {
        self.flags & COOKIE_CACHE_ENTRY != 0
    }

    pub fn is_expired(&self, now: i64) -> bool {
        self.expires.is_some_and(|deadline| deadline <= now)
    }
}

#[derive(Debug, Clone)]
pub struct UrlCacheStore {
    max_entries: usize,
    max_bytes: u64,
    entries: Vec<CacheEntry>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl Default for UrlCacheStore {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ENTRIES, DEFAULT_MAX_BYTES)
    }
}

impl UrlCacheStore {
    pub fn new(max_entries: usize, max_bytes: u64) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            entries: Vec::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().map(|entry| entry.size).sum()
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    pub fn entries(&self) -> &[CacheEntry] {
        &self.entries
    }

    fn fits(&self, candidate: &CacheEntry) -> bool {
        if self.max_entries == 0 || self.max_bytes == 0 {
            return false;
        }
        let entries = self.entries.len() + 1;
        let bytes = self.total_bytes().saturating_add(candidate.size);
        entries <= self.max_entries && bytes <= self.max_bytes
    }

    /// Insert or replace one entry. Replacement keeps the original creation
    /// time and accumulated hit count, as a URL cache refresh does. Insertion
    /// evicts the least-recently-used unpinned entry when the bounds require it.
    pub fn insert(&mut self, entry: CacheEntry) -> bool {
        if entry.url.is_empty() {
            return false;
        }
        if let Some(index) = self.entries.iter().position(|old| old.url == entry.url) {
            let old = &self.entries[index];
            let created = old.created;
            let hits = old.hits;
            self.entries[index] = CacheEntry {
                created,
                hits,
                ..entry
            };
            self.enforce_bounds();
            return true;
        }
        if !self.fits(&entry) {
            self.evict_until_fits(&entry);
            if !self.fits(&entry) {
                return false;
            }
        }
        self.entries.push(entry);
        true
    }

    fn evict_until_fits(&mut self, candidate: &CacheEntry) {
        while !self.entries.is_empty() {
            let Some(victim) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| !entry.is_sticky() && !entry.is_cookie())
                .min_by_key(|(_, entry)| (entry.last_access, entry.created))
                .map(|(index, _)| index)
            else {
                return;
            };
            self.entries.remove(victim);
            self.evictions += 1;
            if self.entries.len() < self.max_entries
                && self.total_bytes().saturating_add(candidate.size) <= self.max_bytes
            {
                return;
            }
        }
    }

    fn enforce_bounds(&mut self) {
        while self.entries.len() > self.max_entries || self.total_bytes() > self.max_bytes {
            let Some(victim) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| !entry.is_sticky() && !entry.is_cookie())
                .min_by_key(|(_, entry)| (entry.last_access, entry.created))
                .map(|(index, _)| index)
            else {
                break;
            };
            self.entries.remove(victim);
            self.evictions += 1;
        }
    }

    /// Record one hit for `url` and update its access time.
    pub fn touch(&mut self, url: &str, now: i64) -> Option<&CacheEntry> {
        let Some(index) = self.entries.iter().position(|entry| entry.url == url) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        let entry = &mut self.entries[index];
        entry.last_access = now;
        entry.hits = entry.hits.saturating_add(1);
        Some(entry)
    }

    /// Look up an entry without counting a hit.
    pub fn get(&self, url: &str) -> Option<&CacheEntry> {
        self.entries.iter().find(|entry| entry.url == url)
    }

    pub fn delete(&mut self, url: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| !entry.url.eq_ignore_ascii_case(url));
        self.entries.len() != before
    }

    /// Remove expired entries, optionally restricted to one cache type.
    pub fn cleanup(&mut self, now: i64, max_age: Option<i64>, flags: Option<u32>) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            if entry.is_sticky() {
                return true;
            }
            if let Some(flags) = flags
                && entry.flags & flags == 0
            {
                return true;
            }
            let expired = entry.is_expired(now);
            let stale = max_age.is_some_and(|age| now.saturating_sub(entry.last_access) > age);
            !(expired || stale)
        });
        before - self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Return matching entries in a stable URL order. The pattern supports
    /// `*` wildcards and compares ASCII case-insensitively, the documented
    /// `FindFirstUrlCacheEntry` form. `flags` is an optional type filter.
    pub fn find(&self, pattern: &str, flags: Option<u32>) -> Vec<&CacheEntry> {
        let mut found: Vec<&CacheEntry> = self
            .entries
            .iter()
            .filter(|entry| flags.is_none_or(|flags| entry.flags & flags != 0))
            .filter(|entry| wildcard_match(pattern, &entry.url))
            .collect();
        found.sort_by(|left, right| left.url.cmp(&right.url));
        found
    }

    /// Return entries of the requested type in stable URL order.
    pub fn enumerate(&self, flags: Option<u32>) -> Vec<&CacheEntry> {
        self.find("*", flags)
    }
}

/// A bounded wildcard match. `*` matches any number of characters; every
/// other character matches itself ASCII case-insensitively.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let text: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut resume) = (None, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            resume = t;
            p += 1;
        } else if let Some(star_at) = star {
            p = star_at + 1;
            resume += 1;
            t = resume;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, size: u64, now: i64) -> CacheEntry {
        CacheEntry {
            size,
            ..CacheEntry::new(url, format!("C:\\cache\\{size}"), now)
        }
    }

    #[test]
    fn insert_touch_and_replace_track_access() {
        let mut store = UrlCacheStore::default();
        assert!(store.insert(entry("http://a/x", 10, 100)));
        assert!(store.insert(entry("http://a/y", 20, 100)));
        assert_eq!(store.len(), 2);
        assert_eq!(store.total_bytes(), 30);
        let touched = store.touch("http://a/x", 200).unwrap();
        assert_eq!(touched.hits, 1);
        assert_eq!(touched.last_access, 200);
        assert!(store.touch("http://missing", 200).is_none());
        assert_eq!(store.misses(), 1);
        let previous_created = store.get("http://a/x").unwrap().created;
        assert!(store.insert(entry("http://a/x", 30, 300)));
        let replaced = store.get("http://a/x").unwrap();
        assert_eq!(
            (replaced.size, replaced.created, replaced.hits),
            (30, previous_created, 1)
        );
    }

    #[test]
    fn bounds_evict_unpinned_entries_first() {
        let mut store = UrlCacheStore::new(2, 1_000);
        let mut pinned = entry("http://a/pinned", 10, 10);
        pinned.flags = STICKY_CACHE_ENTRY;
        assert!(store.insert(pinned));
        assert!(store.insert(entry("http://a/one", 10, 20)));
        assert!(store.insert(entry("http://a/two", 10, 30)));
        assert_eq!(store.len(), 2);
        assert!(store.get("http://a/pinned").is_some());
        assert!(store.get("http://a/one").is_none());
        assert_eq!(store.evictions(), 1);
        assert!(!UrlCacheStore::new(1, 5).insert(entry("http://a/big", 10, 0)));
    }

    #[test]
    fn wildcard_search_is_ordered_and_case_insensitive() {
        let mut store = UrlCacheStore::default();
        store.insert(entry("http://Example.com/a", 1, 0));
        store.insert(entry("http://example.com/b", 1, 0));
        store.insert(entry("http://other.test/c", 1, 0));
        assert_eq!(store.find("http://example.com/*", None).len(), 2);
        assert_eq!(store.find("*other*", None).len(), 1);
        assert_eq!(store.find("http://example.com/a", None).len(), 1);
        assert!(wildcard_match("*", ""));
        assert!(wildcard_match("a*b*c", "aXXbYYc"));
        assert!(!wildcard_match("a*b", "abx"));
    }

    #[test]
    fn expiry_and_type_cleanup_respect_pins() {
        let mut store = UrlCacheStore::default();
        let mut expired = entry("http://a/expired", 1, 100);
        expired.expires = Some(150);
        let mut cookie = entry("http://a/cookie", 1, 100);
        cookie.flags = COOKIE_CACHE_ENTRY;
        let mut sticky = entry("http://a/sticky", 1, 100);
        sticky.flags = STICKY_CACHE_ENTRY;
        sticky.expires = Some(150);
        store.insert(expired);
        store.insert(cookie);
        store.insert(sticky);
        assert_eq!(store.cleanup(200, None, None), 1);
        assert_eq!(store.cleanup(200, Some(1_000), Some(COOKIE_CACHE_ENTRY)), 0);
        assert_eq!(store.cleanup(300, Some(50), Some(COOKIE_CACHE_ENTRY)), 1);
        assert!(store.get("http://a/sticky").is_some());
        assert_eq!(store.hit_rate(), 0.0);
    }
}
