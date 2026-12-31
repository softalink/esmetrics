//! Label matchers. vmctl selects series only with a single `=~` matcher.
use anyhow::Result;
use esm_util::regexutil::{CompiledRegex, compile};

/// `name=~"value"`
pub struct RegexpMatcher {
    pub name: String,
    pub value: String,
    re: CompiledRegex,
}

impl RegexpMatcher {
    pub fn new(name: &str, value: &str) -> Result<RegexpMatcher> {
        // An unbalanced parenthesis must not end the group below.
        compile(value)?;
        let re = compile(&format!("^(?s:{value})$"))?;
        Ok(RegexpMatcher { name: name.to_owned(), value: value.to_owned(), re })
    }

    pub fn is_match(&self, value: &[u8]) -> bool {
        self.re.is_match(value)
    }
}
