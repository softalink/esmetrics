//! `lib/awsapi`: AWS credentials, request signing and the EC2 API.
mod config;
mod credentials_file;
mod sign;
pub mod xml;

pub use config::{Config, ConfigOptions, Filter, get_filters_query_string};
pub use sign::{SigningCredentials, hash_hex, sign_all_headers};
