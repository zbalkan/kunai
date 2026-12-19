//! Hash maps and sets for kunai's in-process lookups.
//!
//! Keys are kernel identifiers, local file contents and loaded IoCs, and a
//! collision only costs a few extra comparisons, so we use a fast
//! non-cryptographic hasher instead of std's HashDoS-resistant SipHash-1-3.

pub type BuildHasher = foldhash::fast::RandomState;
pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasher>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasher>;
