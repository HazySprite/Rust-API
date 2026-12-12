//! Sharded Concurrent Cache & Rate Limiter (rust-advance Ch.04, 14, 25).
//!
//! ต่อยอดตรงจาก Capstone บท 25 (`ShardedStore`):
//! - ใช้ Const Generic `<const SHARDS: usize>` + inline `const { assert!(SHARDS.is_power_of_two()) }`
//! - ใช้ `const fn fnv1a_hash` เลือก shard ด้วย bitwise AND (`& (SHARDS - 1)`) เร็วระดับ O(1)
//! - ใช้ `RwLock` แยกแต่ละ shard เพื่อให้หลาย reader อ่านพร้อมกันได้โดยลด Lock Contention
//! - Lazy TTL expiration: ขอ write lock เฉพาะเมื่อเจอ entry ที่หมดอายุจริง ๆ

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// Compile-time / Runtime FNV-1a 64-bit hash (rust-advance Ch.04 & Ch.25)
pub const fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

struct CacheEntry<V> {
    value: V,
    expires_at: Instant,
}

impl<V> CacheEntry<V> {
    fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at
    }
}

/// Generic Sharded Concurrent Cache พร้อม TTL และ Lazy Eviction
pub struct ShardedCache<V, const SHARDS: usize = 16> {
    shards: [RwLock<HashMap<String, CacheEntry<V>>>; SHARDS],
}

impl<V: Clone, const SHARDS: usize> ShardedCache<V, SHARDS> {
    pub fn new() -> Self {
        const {
            assert!(
                SHARDS > 0 && SHARDS.is_power_of_two(),
                "SHARDS must be a non-zero power of two"
            );
        }
        Self {
            shards: std::array::from_fn(|_| RwLock::new(HashMap::new())),
        }
    }

    #[inline]
    fn shard_index(key: &str) -> usize {
        (fnv1a_hash(key.as_bytes()) as usize) & (SHARDS - 1)
    }

    pub fn get(&self, key: &str) -> Option<V> {
        let shard = &self.shards[Self::shard_index(key)];
        let now = Instant::now();

        let expired = {
            let map = shard.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            match map.get(key) {
                Some(entry) if !entry.is_expired(now) => return Some(entry.value.clone()),
                Some(_) => true,
                None => false,
            }
        };

        if expired {
            let mut map = shard.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            if map.get(key).is_some_and(|e| e.is_expired(now)) {
                map.remove(key);
            }
        }
        None
    }

    pub fn set(&self, key: String, value: V, ttl: Duration) {
        let shard = &self.shards[Self::shard_index(&key)];
        let mut map = shard.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.insert(
            key,
            CacheEntry {
                value,
                expires_at: Instant::now() + ttl,
            },
        );
    }

    pub fn invalidate(&self, key: &str) -> bool {
        let shard = &self.shards[Self::shard_index(key)];
        let mut map = shard.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(key).is_some()
    }

    pub fn clear(&self) {
        for shard in &self.shards {
            let mut map = shard.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.clear();
        }
    }
}

impl<V: Clone, const SHARDS: usize> Default for ShardedCache<V, SHARDS> {
    fn default() -> Self {
        Self::new()
    }
}

struct WindowBucket {
    count: u64,
    window_start: Instant,
}

/// Sharded Fixed-Window Rate Limiter สำหรับป้องกัน abuse ต่อ IP / Client Key
pub struct ShardedRateLimiter<const SHARDS: usize = 16> {
    shards: [RwLock<HashMap<String, WindowBucket>>; SHARDS],
    max_requests: u64,
    window: Duration,
}

impl<const SHARDS: usize> ShardedRateLimiter<SHARDS> {
    pub fn new(max_requests: u64, window: Duration) -> Self {
        const {
            assert!(
                SHARDS > 0 && SHARDS.is_power_of_two(),
                "SHARDS must be a non-zero power of two"
            );
        }
        Self {
            shards: std::array::from_fn(|_| RwLock::new(HashMap::new())),
            max_requests: max_requests.max(1),
            window,
        }
    }

    /// ตรวจสอบและนับสิทธิ์ของ `key` — คืน `Ok(remaining)` หรือ `Err(retry_after_secs)`
    pub fn check_and_record(&self, key: &str) -> Result<u64, u64> {
        let idx = (fnv1a_hash(key.as_bytes()) as usize) & (SHARDS - 1);
        let now = Instant::now();
        let mut map = self.shards[idx]
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(bucket) = map.get_mut(key) {
            let elapsed = now.saturating_duration_since(bucket.window_start);
            if elapsed >= self.window {
                bucket.count = 1;
                bucket.window_start = now;
                return Ok(self.max_requests.saturating_sub(1));
            }
            if bucket.count >= self.max_requests {
                let remaining = self.window.saturating_sub(elapsed);
                return Err(remaining.as_secs().max(1));
            }
            bucket.count += 1;
            return Ok(self.max_requests.saturating_sub(bucket.count));
        }

        // Prevent unbounded map growth under random IP floods
        if map.len() > 10_000 {
            map.retain(|_, b| now.saturating_duration_since(b.window_start) < self.window);
        }

        map.insert(
            key.to_owned(),
            WindowBucket {
                count: 1,
                window_start: now,
            },
        );
        Ok(self.max_requests.saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sharded_cache_ttl_and_invalidation() {
        let cache: ShardedCache<String, 16> = ShardedCache::new();
        cache.set("p1".into(), "Laptop".into(), Duration::from_secs(60));
        assert_eq!(cache.get("p1").as_deref(), Some("Laptop"));

        assert!(cache.invalidate("p1"));
        assert_eq!(cache.get("p1"), None);

        cache.set("expired".into(), "gone".into(), Duration::ZERO);
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(cache.get("expired"), None);
    }

    #[test]
    fn test_rate_limiter_enforces_limit() {
        let limiter: ShardedRateLimiter<8> = ShardedRateLimiter::new(2, Duration::from_secs(60));
        assert_eq!(limiter.check_and_record("127.0.0.1"), Ok(1));
        assert_eq!(limiter.check_and_record("127.0.0.1"), Ok(0));
        assert!(limiter.check_and_record("127.0.0.1").is_err());
        assert_eq!(limiter.check_and_record("10.0.0.2"), Ok(1));
    }
}
