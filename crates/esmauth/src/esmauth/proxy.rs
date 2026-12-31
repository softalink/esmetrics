//! Serving requests: authorization, routing and proxying. Ports `main.go`.
use std::borrow::Cow;
use std::io::{Read, Write};
use std::sync::{Arc, Once};
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_auth_lib::jwt::Token;
use esm_http::client::{self, Response};
use esm_http::cookie;
use esm_http::httpserver::{
    Request, ResponseWriter, check_auth_flag, errorf, get_quoted_remote_addr, get_request_uri, redacted_url,
    with_status_code,
};
use esm_http::netutil::is_trivial_network_error;
use esm_http::url::Url;
use esm_http::{Canceler, httpserver};
use esm_runtime::flagutil::Password;
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_runtime::{clock, infof, metrics, procutil, warnf};
use parking_lot::{Mutex, RwLock};

use super::body::{BufferSizes, RequestBody, buffer_request_body};
use super::config::{HeadersConf, User};
use super::flags;
use super::jwt_users::{find_jwt_user, replace_jwt_placeholders};
use super::limiter::{Context, ContextError, Limiter, Permit};
use super::metrics::*;
use super::reload::State;
use super::requests::{
    auth_tokens_from_request, debug_info, masked_tokens, sanitize_request_headers, update_headers_by_config,
    without_hop_headers,
};
use super::sso::{SSO_COOKIE_NAME, process_sso_login, sso_token};
use super::target_url::{Route, merge_urls, normalize_url};
use super::url_prefix::{BackendLease, UrlPrefix};

/// The settings of a [`Gateway`], taken from the flags.
pub(super) struct Options {
    pub buffer_sizes: BufferSizes,
    pub max_concurrent_requests: usize,
    pub max_queue_duration: Duration,
    pub reload_auth_key: Password,
    pub log_invalid_auth_tokens: bool,
    pub remove_forwarded_for: bool,
    /// The request headers with auth tokens; `Authorization` if empty.
    pub auth_headers: Vec<String>,
}

impl Options {
    pub fn from_flags() -> Self {
        Options {
            buffer_sizes: BufferSizes {
                buffer: flags::REQUEST_BUFFER_SIZE.get().n,
                max_to_retry: flags::MAX_REQUEST_BODY_SIZE_TO_RETRY.get().n,
            },
            max_concurrent_requests: usize::try_from(*flags::MAX_CONCURRENT_REQUESTS.get()).unwrap_or(0),
            max_queue_duration: *flags::MAX_QUEUE_DURATION.get(),
            reload_auth_key: flags::RELOAD_AUTH_KEY.get().clone(),
            log_invalid_auth_tokens: *flags::LOG_INVALID_AUTH_TOKENS.get(),
            remove_forwarded_for: *flags::REMOVE_XFF_HEADER.get(),
            auth_headers: flags::HTTP_AUTH_HEADER.get().0.clone(),
        }
    }
}

/// The proxy with its current config.
pub(super) struct Gateway {
    pub opts: Options,
    /// The limit for all the users together.
    limiter: Arc<Limiter>,
    limiter_metrics: Once,
    pub(super) state: RwLock<Arc<State>>,
    /// Held while a new config is applied.
    pub(super) reload: Mutex<()>,
}

/// A failed or finished attempt to proxy a request.
#[derive(PartialEq)]
enum Attempt {
    /// The client got a response.
    Done,
    /// Try the same backend again.
    RetryLocally,
    /// Try another backend.
    Failed,
}

/// A request on its way through the proxy.
struct Proxied<'a> {
    user: &'a User,
    user_name: &'a str,
    token: Option<&'a Token>,
    body: RequestBody,
    canceler: Canceler,
    opts: &'a Options,
}

/// Where a request goes.
#[derive(Clone, Copy)]
struct Destination<'a> {
    up: &'a UrlPrefix,
    hc: &'a HeadersConf,
    /// Whether this is the `default_url`.
    is_default: bool,
}

/// The URL of a request to a backend. It prints without credentials.
#[derive(Clone, Copy)]
struct Target<'a> {
    url: &'a Url,
    /// `url` without the credentials which are encoded in its `request_path` parameter.
    shown: &'a Url,
}

impl std::fmt::Display for Target<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&redacted_url(self.shown))
    }
}

impl Gateway {
    pub fn new(opts: Options) -> Self {
        Gateway {
            limiter: Arc::new(Limiter::new(opts.max_concurrent_requests)),
            limiter_metrics: Once::new(),
            opts,
            state: RwLock::default(),
            reload: Mutex::default(),
        }
    }

    pub(super) fn state(&self) -> Arc<State> {
        Arc::clone(&self.state.read())
    }

    /// Serves the requests for vmauth itself. Returns false for the others.
    pub fn handle_internal(&self, w: &mut ResponseWriter, r: &mut Request) -> bool {
        if r.path() != "/-/reload" {
            return false;
        }
        if check_auth_flag(w, r, &self.opts.reload_auth_key) {
            CONFIG_RELOAD_REQUESTS.inc();
            procutil::self_sighup();
            w.write_header(200);
        }
        true
    }

    pub fn handle_with_internal_routes(&self, w: &mut ResponseWriter, r: &mut Request) -> bool {
        self.handle_internal(w, r) || self.handle(w, r)
    }

    /// Serves the requests to proxy.
    pub fn handle(&self, w: &mut ResponseWriter, r: &mut Request) -> bool {
        match r.path() {
            "/_vmauth/sso/start" => {
                self.process_sso_start(w, r);
                return true;
            }
            "/_vmauth/sso/callback" => {
                self.process_sso_callback(w, r);
                return true;
            }
            _ => {}
        }
        let state = self.state();
        let tokens = auth_tokens_from_request(r, &self.opts.auth_headers);
        let sso_token = sso_token(&state.ac, &r.headers).to_owned();
        if tokens.is_empty() && sso_token.is_empty() {
            self.process_empty_auth_request(w, r, &state);
            return true;
        }
        if let Some(user) = tokens.iter().find_map(|t| state.users.get(t)) {
            self.process_user_request(w, r, &state, user, None);
            return true;
        }
        // The SSO cookie is verified only as jwt token. Matching it against static auth tokens
        // would allow brute-forcing them via the SSO cookie without the slowdown.
        let log_invalid = self.opts.log_invalid_auth_tokens;
        if let Some((user, token)) = find_jwt_user(&state.jwt_users, &tokens, &sso_token, log_invalid) {
            // Without the vm_access claim and its default, the request is processed as an unauthorized one.
            let has_default = user.info.jwt.as_ref().is_some_and(|c| c.default_vm_access_claim.is_some());
            if token.has_vm_access_claim() || has_default {
                self.process_user_request(w, r, &state, &user, Some(&token));
                return true;
            }
            if log_invalid {
                infof!(
                    "jwt token for user {} has no `vm_access` claim and `default_vm_access_claim` is not configured; add `vm_access` claim to the jwt token or set `default_vm_access_claim` in esmauth config; see https://docs.victoriametrics.com/victoriametrics/vmauth/#jwt-claim-based-request-templating",
                    Quoted(&user.info.name())
                );
            }
        }
        // The requests carrying only an SSO cookie get the login page if possible. The ones with other tokens remain
        // subject to the brute-force slowdown. Otherwise an arbitrary cookie could be added to bypass it.
        if tokens.is_empty() {
            if !process_sso_login(w, r, &state.ac, true) {
                self.handle_invalid_auth_token(w, r, &state, &[sso_token]);
            }
            return true;
        }
        // Slow down all the requests with invalid auth tokens in order to prevent brute-forcing them.
        // This includes requests with a valid jwt token without vm_access claim, since an attacker
        // can combine such a token with other auth tokens, which are brute-forced against static users.
        slowdown_unauthorized_response(&state, r);
        self.handle_invalid_auth_token(w, r, &state, &tokens);
        true
    }

    fn process_empty_auth_request(&self, w: &mut ResponseWriter, r: &mut Request, state: &State) {
        if process_sso_login(w, r, &state.ac, false) {
            return;
        }
        let user = state.ac.unauthorized_user.as_deref();
        if let Some(user) = user.filter(|u| u.info.has_any_urls()) {
            self.process_user_request(w, r, state, user, None);
            return;
        }
        if let Some(user) = user {
            user.info.log_request(r, "unauthorized", 401, Duration::ZERO, &self.opts.auth_headers);
        }
        handle_missing_authorization_error(w);
    }

    fn handle_invalid_auth_token(&self, w: &mut ResponseWriter, r: &mut Request, state: &State, tokens: &[String]) {
        let user = state.ac.unauthorized_user.as_deref();
        if let Some(user) = user.filter(|u| u.info.has_any_urls()) {
            self.process_user_request(w, r, state, user, None);
            return;
        }
        INVALID_AUTH_TOKEN_REQUESTS.inc();
        if let Some(user) = user {
            user.info.log_request(r, "unauthorized", 401, Duration::ZERO, &self.opts.auth_headers);
        }
        if self.opts.log_invalid_auth_tokens {
            let err = anyhow!("cannot authorize request with auth tokens {}", masked_tokens(tokens));
            errorf(w, r, &with_status_code(err, 401));
        } else {
            w.error("Unauthorized", 401);
        }
    }

    /// The context for waiting in the queue.
    pub(super) fn context(&self, r: &Request) -> Context {
        Context::new(r.canceler(), self.opts.max_queue_duration)
    }

    fn process_user_request(
        &self,
        w: &mut ResponseWriter,
        r: &mut Request,
        state: &State,
        user: &User,
        token: Option<&Token>,
    ) {
        let start = clock::monotonic_nanos();
        user.requests.inc();
        let mut user_name = user.info.name();
        if user_name.is_empty() {
            "unauthorized".clone_into(&mut user_name);
        }
        self.limit_and_proxy(w, r, state, user, &user_name, token);
        if user.info.access_log.is_some() {
            // Go logs the status 0 if there was no response.
            let status = if w.started() { w.status() } else { 0 };
            let elapsed = Duration::from_nanos((clock::monotonic_nanos() - start).unsigned_abs());
            user.info.log_request(r, &user_name, status, elapsed, &self.opts.auth_headers);
        }
        user.requests_duration.update_duration(start);
    }

    /// Proxies the request once the limits on concurrent requests allow it.
    fn limit_and_proxy(
        &self,
        w: &mut ResponseWriter,
        r: &mut Request,
        state: &State,
        user: &User,
        user_name: &str,
        token: Option<&Token>,
    ) {
        let ctx = self.context(r);
        let _global_permit = match self.begin_concurrency_limit(&ctx) {
            Ok(permit) => permit,
            Err(err) => return handle_concurrency_limit_error(w, r, &err),
        };
        let body = match self.read_body_start(r, &ctx, user_name) {
            Ok(body) => body,
            Err(err) => return errorf(w, r, &err),
        };
        let _user_permit = match begin_user_concurrency_limit(user, &ctx) {
            Ok(permit) => permit,
            Err(err) => return handle_concurrency_limit_error(w, r, &err),
        };
        let mut p = Proxied { user, user_name, token, body, canceler: r.canceler(), opts: &self.opts };
        p.process_request(w, r, state);
    }

    pub(super) fn begin_concurrency_limit(&self, ctx: &Context) -> Result<Permit<'_>> {
        self.limiter_metrics.call_once(|| {
            let limiter = Arc::clone(&self.limiter);
            metrics::register_gauge("vmauth_concurrent_requests_capacity", move || limiter.capacity() as f64);
            let limiter = Arc::clone(&self.limiter);
            metrics::register_gauge("vmauth_concurrent_requests_current", move || limiter.current() as f64);
        });
        self.limiter.acquire(ctx).map_err(|reason| {
            let limit = self.limiter.capacity();
            match reason {
                ContextError::DeadlineExceeded => {
                    CONCURRENT_REQUESTS_LIMIT_REACHED.inc();
                    anyhow!(
                        "cannot start executing the request during -maxQueueDuration={} because -maxConcurrentRequests={limit} concurrent requests are executed",
                        format_duration(ctx.timeout())
                    )
                }
                ContextError::Canceled => anyhow!(
                    "cannot start executing the request because -maxConcurrentRequests={limit} concurrent requests are executed: context canceled"
                ),
            }
        })
    }

    /// Reads the initial chunk of the request body, while the queue duration lasts.
    fn read_body_start(&self, r: &mut Request, ctx: &Context, user_name: &str) -> Result<RequestBody> {
        if r.content_length == 0 {
            return Ok(RequestBody::None);
        }
        // The rest of the body and the response aren't limited.
        let limit = r.limit_body_reads(ctx.deadline());
        let body = buffer_request_body(ctx, std::mem::take(&mut r.body), self.opts.buffer_sizes, user_name);
        drop(limit);
        let body = body?;
        if let RequestBody::Complete { data, .. } = &body
            && r.method == "POST"
        {
            // For the form in log messages.
            r.body = httpserver::Body::Bytes(std::io::Cursor::new(data.to_vec()));
        }
        Ok(body)
    }
}

fn begin_user_concurrency_limit<'a>(user: &'a User, ctx: &Context) -> Result<Permit<'a>> {
    user.limiter.acquire(ctx).map_err(|reason| {
        let (limit, name) = (user.limiter.capacity(), user.info.name());
        match reason {
            ContextError::DeadlineExceeded => {
                user.concurrency_limit_reached.inc();
                anyhow!(
                    "cannot start executing the request during -maxQueueDuration={} because {limit} concurrent requests from the user {name} are executed",
                    format_duration(ctx.timeout())
                )
            }
            ContextError::Canceled => anyhow!(
                "cannot start executing the request because {limit} concurrent requests from the user {name} are executed: context canceled"
            ),
        }
    })
}

fn handle_missing_authorization_error(w: &mut ResponseWriter) {
    w.set_header("Www-Authenticate", "Basic realm=\"Restricted\"");
    w.error("missing 'Authorization' request header", 401);
}

fn handle_concurrency_limit_error(w: &mut ResponseWriter, r: &mut Request, err: &anyhow::Error) {
    if r.is_canceled() {
        // Do not return any response for the request canceled by the client,
        // since the connection to the client is already closed.
        CLIENT_CANCELED_REQUESTS.inc();
        return;
    }
    w.headers_mut().add("Retry-After", "10");
    errorf(w, r, &with_status_code(anyhow!("{err:#}"), 429));
}

/// Adds a random delay in the [2..3] seconds range before returning an unauthorized response.
/// This reduces the effectiveness of brute-force.
///
/// The delay is skipped if there are no users with static credentials (auth_token, bearer_token or username/password),
/// since there is nothing to brute-force in this case.
///
/// Recommended by OWASP Top10:
/// <https://owasp.org/Top10/2025/A07_2025-Authentication_Failures>
fn slowdown_unauthorized_response(state: &State, r: &Request) {
    if state.users.is_empty() {
        return;
    }
    let delay = Duration::from_millis(2000 + rand::random_range(0..1000));
    let ctx = Context::new(r.canceler(), delay);
    while ctx.err().is_none() {
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Proxied<'_> {
    fn process_request(&mut self, w: &mut ResponseWriter, r: &mut Request, state: &State) {
        let u = normalize_url(&r.url);
        let info = &self.user.info;
        // Authorization should be requested for http requests without credentials
        // to a route that is not in the configuration for unauthorized user.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5236
        let may_authorize = info.name().is_empty() && !state.users.is_empty();
        let auth_headers = &self.opts.auth_headers;
        let dump =
            |r: &Request| if info.dump_request_on_errors { debug_info(&u, r, auth_headers) } else { String::new() };
        let destination = match info.route(&u, &r.host, &r.headers) {
            Route::Found(up, hc) => Destination { up, hc, is_default: false },
            // Request authorization instead of confirming the path is denied.
            Route::Denied if may_authorize => return handle_missing_authorization_error(w),
            Route::Denied => {
                DENIED_REQUESTS.inc();
                let err = anyhow!(
                    "user {} is denied access to {} via `deny_paths`{}",
                    self.user_name,
                    Quoted(&redacted_url(&u)),
                    dump(r)
                );
                return errorf(w, r, &with_status_code(err, 403));
            }
            Route::Missing => match &info.default_url {
                Some(up) => Destination { up, hc: &info.headers_conf, is_default: true },
                None if may_authorize => return handle_missing_authorization_error(w),
                None => {
                    MISSING_ROUTE_REQUESTS.inc();
                    let err =
                        anyhow!("user {} missing route for {}{}", self.user_name, Quoted(&redacted_url(&u)), dump(r));
                    return errorf(w, r, &err);
                }
            },
        };
        let up = destination.up;
        for _ in 0..up.backends_count() {
            let Some(bu) = up.backend_url() else { break };
            if self.try_backend(w, r, &u, destination, &bu) {
                return;
            }
            bu.set_broken();
            self.user.backend_errors.inc();
        }
        let err = anyhow!(
            "all the {} backends for the user {} are unavailable for proxying the request - check previous WARN logs to see the exact error for each failed backend",
            up.backends_count(),
            Quoted(self.user_name)
        );
        errorf(w, r, &with_status_code(err, 502));
        self.user.request_errors.inc();
    }

    /// Sends the request to the backend. Returns false if another one must be tried.
    fn try_backend(
        &mut self,
        w: &mut ResponseWriter,
        r: &mut Request,
        u: &Url,
        destination: Destination,
        bu: &BackendLease,
    ) -> bool {
        let Destination { up, hc, is_default } = destination;
        let (url, hc) = match self.token {
            Some(token) => {
                let default = self.user.info.jwt.as_ref().and_then(|c| c.default_vm_access_claim.as_ref());
                let claim = default.filter(|_| !token.has_vm_access_claim()).unwrap_or(token.vm_access());
                // for security reasons allow templating only for configured url values and headers
                replace_jwt_placeholders(bu, hc, claim)
            }
            None => (Cow::Borrowed(&bu.url), Cow::Borrowed(hc)),
        };
        let (target, shown) = if is_default {
            // Don't change path and add request_path query param for default route.
            let with_request_path = |path: &str| {
                let mut query = url.query();
                query.set("request_path", path);
                Url { raw_query: query.encode(), ..Url::clone(&url) }
            };
            (with_request_path(&u.to_string()), Some(with_request_path(&redacted_url(u))))
        } else {
            // Update path for regular routes.
            (merge_urls(&url, u, up.drop_src_path_prefix_parts, &up.merge_query_args), None)
        };
        let target = Target { shown: shown.as_ref().unwrap_or(&target), url: &target };
        let retry_codes = up.retry_status_codes.as_deref().unwrap_or_default();
        for is_retry in [false, true] {
            match self.try_processing_request(w, r, target, &hc, retry_codes, bu) {
                Attempt::Done => return true,
                Attempt::RetryLocally if !is_retry => {}
                _ => return false,
            }
        }
        false
    }

    fn backend_request(&self, r: &Request, target: &Url, hc: &HeadersConf) -> client::Request {
        let mut headers = sanitize_request_headers(r, self.opts.remove_forwarded_for);
        headers.set("User-Agent", "vmauth");
        update_headers_by_config(&mut headers, &hc.request_headers);
        let cookie_header = self.user.info.jwt.as_ref().map_or("", |c| &c.proxy_cookie_authorization_token);
        if !cookie_header.is_empty()
            && let Some(token) = cookie::get(&r.headers, SSO_COOKIE_NAME).filter(|t| !t.is_empty())
        {
            headers.set(cookie_header, &format!("Bearer {token}"));
        }
        // Go's transport ignores the userinfo.
        let mut request = client::Request::from_url(&r.method, Url { user: None, ..target.clone() });
        request.headers = headers;
        request.host = if hc.keep_original_host == Some(true) {
            r.host.clone()
        } else {
            let configured = hc.request_headers.iter().find(|h| h.name == "Host").map(|h| h.value.clone());
            configured.filter(|h| !h.is_empty()).unwrap_or_else(|| target.host.clone())
        };
        request.cancel = Some(self.canceler.clone());
        request
    }

    fn try_processing_request(
        &mut self,
        w: &mut ResponseWriter,
        r: &mut Request,
        target: Target,
        hc: &HeadersConf,
        retry_codes: &[i64],
        bu: &BackendLease,
    ) -> Attempt {
        let user = self.user;
        user.backend_requests.inc();
        let can_retry = self.body.can_retry();
        let mut request = self.backend_request(r, target.url, hc);
        self.body.attach(&mut request, r.content_length);
        let result = user.transport.round_trip(&request);
        // Closes the connection of an incomplete upload.
        drop(request);

        if self.canceler.is_canceled() {
            // Do not retry canceled requests.
            CLIENT_CANCELED_REQUESTS.inc();
            return Attempt::Done;
        }
        let shown = target;
        let response = match result {
            Ok(response) => response,
            Err(err) if !can_retry => {
                // Request body cannot be re-sent to another backend. Return the error to the client then.
                errorf(w, r, &with_status_code(anyhow!("cannot proxy the request to {shown}: {err:#}"), 503));
                user.backend_errors.inc();
                user.request_errors.inc();
                bu.set_broken();
                return Attempt::Done;
            }
            // Retry request at the same backend on trivial network errors, such as proxy idle timeout misconfiguration or socket close by OS
            Err(err) if is_trivial_network_error(&format!("{err:#}")) => return Attempt::RetryLocally,
            Err(err) => {
                // Retry the request at another backend
                warnf!(
                    "remoteAddr: {}; requestURI: {}; request to {} failed: {:#}, retrying the request at another backend",
                    get_quoted_remote_addr(r),
                    get_request_uri(r),
                    shown,
                    err
                );
                return Attempt::Failed;
            }
        };
        if retry_codes.contains(&i64::from(response.status)) {
            if !can_retry {
                // If we get an error from the retry_status_codes list, but cannot execute retry,
                // we consider such a request an error as well.
                let err = anyhow!(
                    "got response status code={} from {shown}, but cannot retry the request at another backend, because the request body has been already consumed",
                    response.status
                );
                errorf(w, r, &with_status_code(err, 503));
                user.backend_errors.inc();
                user.request_errors.inc();
                return Attempt::Done;
            }
            // Retry requests at other backends if it matches retryStatusCodes.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4893
            let codes = retry_codes.iter().map(i64::to_string).collect::<Vec<_>>().join(" ");
            warnf!(
                "remoteAddr: {}; requestURI: {}; request to {} failed, retrying the request at another backend because response status code={} belongs to retry_status_codes=[{}]",
                get_quoted_remote_addr(r),
                get_request_uri(r),
                shown,
                response.status,
                codes
            );
            return Attempt::Failed;
        }
        self.send_response(w, r, response, hc, shown);
        Attempt::Done
    }

    /// Copies the response of the backend to the client.
    fn send_response(
        &self,
        w: &mut ResponseWriter,
        r: &mut Request,
        response: Response,
        hc: &HeadersConf,
        shown: Target,
    ) {
        for (name, value) in without_hop_headers(&response.headers).iter_bytes() {
            w.headers_mut().add_bytes(name, value);
        }
        update_headers_by_config(w.headers_mut(), &hc.response_headers);
        w.write_header(response.status);
        let result = copy_stream_to_client(w, response.body);
        if self.canceler.is_canceled() {
            CLIENT_CANCELED_REQUESTS.inc();
            return;
        }
        if let Err(err) = result
            && !is_trivial_network_error(&err)
        {
            warnf!(
                "remoteAddr: {}; requestURI: {}; error when proxying response body from {}: {}",
                get_quoted_remote_addr(r),
                get_request_uri(r),
                shown,
                err
            );
            self.user.request_errors.inc();
        }
    }
}

/// Copies the body, sending the data to the client as soon as it arrives in order to reduce delays.
/// See <https://github.com/VictoriaMetrics/VictoriaLogs/issues/667>
fn copy_stream_to_client(client: &mut ResponseWriter, mut backend: Box<dyn Read + Send>) -> Result<(), String> {
    let mut buf = vec![0; 16 * 1024];
    loop {
        match backend.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => client
                .write_all(&buf[..n])
                .and_then(|()| client.flush())
                .map_err(|e| format!("cannot write data to client: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("cannot read data from backend: {e}")),
        }
    }
}
