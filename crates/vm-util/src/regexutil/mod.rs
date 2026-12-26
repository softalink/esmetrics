//! `lib/regexutil`: fast matching of regexps with literal parts.
mod compact;
mod compile;
mod promregex;
mod regex;
mod simplify;
pub mod syntax;

pub use self::regex::Regex;
pub use compile::{CompiledRegex, compile};
pub use promregex::PromRegex;
pub use simplify::{
    get_or_values_prom_regex, get_or_values_regex, remove_start_end_anchors, simplify_prom_regex, simplify_regex,
};
