//! `lib/auth`: tenant tokens.
use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt::Quoted;

/// The tenant of a request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Token {
    pub account_id: u32,
    pub project_id: u32,
}

impl std::fmt::Display for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.project_id == 0 {
            write!(f, "{}", self.account_id)
        } else {
            write!(f, "{}:{}", self.account_id, self.project_id)
        }
    }
}

/// Go's `Token.String` for a possibly absent token: `multitenant` if there is none.
pub fn token_string(token: Option<&Token>) -> String {
    token.map_or_else(|| "multitenant".to_owned(), ToString::to_string)
}

fn parse_id(s: &str, what: &str) -> Result<u32> {
    let err = |why: &str| anyhow!("cannot parse {what} from {s}: strconv.ParseUint: parsing {s}: {why}", s = Quoted(s));
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err("invalid syntax"));
    }
    s.parse().map_err(|_| err("value out of range"))
}

impl Token {
    /// `NewToken` of the cluster version: parses `accountID[:projectID]`.
    pub fn new(auth_token: &str) -> Result<Token> {
        Self::parse(auth_token).with_context(|| format!("cannot parse authToken {}", Quoted(auth_token)))
    }

    /// `ParseToken`: like [`new`](Self::new), but the error doesn't start with the token. This is `NewToken` of the single-node version.
    pub fn parse(auth_token: &str) -> Result<Token> {
        let items: Vec<&str> = auth_token.split(':').collect();
        if items.len() > 2 {
            bail!("unexpected number of items in authToken {}; got {}; want 1 or 2", Quoted(auth_token), items.len());
        }
        Ok(Token {
            account_id: parse_id(items[0], "accountID")?,
            project_id: items.get(1).map_or(Ok(0), |s| parse_id(s, "projectID"))?,
        })
    }

    /// Like [`new`](Self::new), returning `None` for `multitenant`.
    pub fn new_possible_multitenant(auth_token: &str) -> Result<Option<Token>> {
        if auth_token == "multitenant" {
            return Ok(None);
        }
        Token::new(auth_token).map(Some)
    }

    /// Like [`parse`](Self::parse), returning `None` for `multitenant`. This is `NewTokenPossibleMultitenant` of the single-node version.
    pub fn parse_possible_multitenant(auth_token: &str) -> Result<Option<Token>> {
        if auth_token == "multitenant" {
            return Ok(None);
        }
        Token::parse(auth_token).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_token_success() {
        let f = |token: &str, want: &str| assert_eq!(Token::new(token).unwrap().to_string(), want);
        // token with accountID only
        f("1", "1");
        // token with accountID and projecTID
        f("1:2", "1:2");
        // max uint32 accountID
        f("4294967295:1", "4294967295:1");
        // max uint32 projectID
        f("1:4294967295", "1:4294967295");
        // max uint32 accountID and projectID
        f("4294967295:4294967295", "4294967295:4294967295");
    }

    #[test]
    fn new_token_possible_multitenant_success() {
        let f = |token: &str, want: &str| {
            assert_eq!(token_string(Token::new_possible_multitenant(token).unwrap().as_ref()), want);
        };
        // token with accountID only
        f("1", "1");
        // token with accountID and projecTID
        f("1:2", "1:2");
        // multitenant
        f("multitenant", "multitenant");
    }

    #[test]
    fn error_text() {
        let err = Token::new("a:b").unwrap_err();
        let want = "cannot parse authToken \"a:b\": cannot parse accountID from \"a\": strconv.ParseUint: parsing \"a\": invalid syntax";
        assert_eq!(format!("{err:#}"), want);
        // Go escapes control characters in another way than Rust.
        let err = Token::parse("\u{1}").unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            r#"cannot parse accountID from "\x01": strconv.ParseUint: parsing "\x01": invalid syntax"#
        );
    }

    #[test]
    fn new_token_failure() {
        let f = |token: &str| assert!(Token::new(token).is_err(), "{token:?}");
        // empty token
        f("");
        // empty accountID and projectID"
        f(":");
        // accountID and projectID not int values
        f("a:b");
        // missed projectID
        f("1:");
        // missed accountID
        f(":2");
        // large int value for accountID
        f("9223372036854775808:1");
        // large value for projectID
        f("2:9223372036854775808");
        // both large values incorrect
        f("9223372036854775809:9223372036854775808");
        // large uint32 values incorrect
        f("4294967297:4294967295");
        //negative accountID
        f("-100:100");
        // negative projectID
        f("100:-100");
        // negative accountID and projectID
        f("-100:-100");
        // accountID is string
        f("abcd:2");
        // projectID is string
        f("2:abcd");
        // empty many parts in the token
        f("::");
        // many string parts in the token
        f("a:b:c");
        // many int parts in the token"
        f("1:2:3");
        // multitenant
        f("multitenant");
    }
}
