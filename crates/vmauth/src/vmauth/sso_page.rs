//! The pages of the single sign-on: `sso.qtpl`.

/// What precedes the content of a page, with a placeholder for the title.
const PAGE_BEGIN: &str = include_str!("sso_page.html");
const PAGE_END: &str = "\n</div>\n</body>\n</html>\n";

/// Escapes text for HTML content and attributes, like quicktemplate.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            c => out.push(c),
        }
    }
    out
}

fn page(title: &str, content: &str) -> String {
    format!("\n{}{content}{PAGE_END}\n", PAGE_BEGIN.replace("{title}", title))
}

/// The page with the login link. `err_message` may be empty.
pub(super) fn login_page(auth_url: &str, err_message: &str) -> String {
    let mut content = "\n    ".to_owned();
    if !err_message.is_empty() {
        content += &format!("\n    <p class=\"error-code\">{}</p>\n    ", escape(err_message));
    }
    content += &format!("\n    <a href=\"{}\">Login with SSO</a>\n", escape(auth_url));
    page("Login", &content)
}

/// The page about a failed login. `err_description` may be empty.
pub(super) fn error_page(err_code: &str, err_description: &str, retry_url: &str) -> String {
    let mut content = format!("\n    <p class=\"error-code\">{}</p>\n    ", escape(err_code));
    if !err_description.is_empty() {
        content += &format!("\n    <p class=\"error-desc\">{}</p>\n    ", escape(err_description));
    }
    content += &format!("\n    <a href=\"{}\">Try again</a>\n", escape(retry_url));
    page("Login error", &content)
}
