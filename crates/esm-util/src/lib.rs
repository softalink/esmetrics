//! Allocation-light helpers ported from the small Go `lib/*` packages.
pub mod atomicutil;
pub mod backupnames;
pub mod bloomfilter;
pub mod bufferedwriter;
pub mod bytesutil;
pub mod chunkedbuffer;
pub mod consistenthash;
pub mod contextutil;
pub mod fastfloat;
pub mod fastjson;
pub mod fasttime;
pub mod formatutil;
#[cfg(test)]
mod go_rand;
pub mod httperror;
pub mod ioutil;
pub mod leveledbytebufferpool;
pub mod pathutil;
pub mod pool;
pub mod regexutil;
pub mod slicesutil;
pub mod snapshotutil;
pub mod stringsutil;
pub mod timerpool;
pub mod timeutil;
pub mod uint64set;
pub mod writeconcurrencylimiter;
