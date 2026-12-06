//! The HTTP request `curl`, `wget` or `gh api` makes, read with each client's own option table, for the
//! API rules in `no_merge`. A request whose method can't be read (an option the table doesn't know, a
//! method from a variable or a config file) counts as a write.

/// What the guard needs to know about a request.
pub struct Request {
    /// The method was read, and it is GET or HEAD.
    pub reads: bool,
    /// The whole body comes from a file, stdin or an expansion: `curl -d @f`, `gh api --input f`.
    pub unseen_body: bool,
    /// Fields whose value comes from a file, stdin or an expansion: `gh api -F event=@f`.
    pub unseen_fields: Vec<String>,
}

/// One option: its short letter (or none), its long name, and whether it takes a value.
struct Spec {
    short: Option<char>,
    long: &'static str,
    value: bool,
}

/// How a client reads its options.
struct Client {
    /// Each entry is `"S long"` or `" long"`, with `=` after a long name that takes a value: from `curl
    /// --help all` (curl 8.14.1), `wget --help` (GNU Wget 1.25.0) and `gh api --help` (gh 2.46.0).
    table: &'static [&'static str],
    /// GNU getopt_long takes any unique prefix of a long name (measured: `wget --meth=PUT` sends PUT);
    /// curl (measured: `curl --verbo` is "unknown") and gh's pflag take only the whole name.
    prefixes: bool,
    /// `--no-NAME` turns a long flag off (curl, wget).
    negations: bool,
    /// `--name=value` gives a long option its value; curl reads `--request=PUT` as an unknown option.
    attached_long: bool,
}

fn spec(entry: &'static str) -> Spec {
    let (short, long) = entry.split_once(' ').expect("table entry");
    Spec { short: short.chars().next(), long: long.trim_end_matches('='), value: long.ends_with('=') }
}

/// The options a client was given, by long name, with their values, and its operands.
type Read = (Vec<(&'static str, Option<String>)>, Vec<String>);

/// What `words` give `client`; None when it was given an option its table doesn't know, or a word bash
/// expands where an option may stand.
fn read(client: &Client, words: &[String]) -> Option<Read> {
    let specs: Vec<Spec> = client.table.iter().copied().map(spec).collect();
    let (mut options, mut operands) = (Vec::new(), Vec::new());
    let mut i = 0;
    while let Some(word) = words.get(i) {
        i += 1;
        if word == "--" {
            operands.extend(words[i..].iter().cloned());
            break;
        }
        // A word bash expands may split into options (`$OPTS` holding `-X PUT`): the request is unknown.
        if unresolved(word) {
            return None;
        }
        if !word.starts_with('-') || word == "-" {
            operands.push(word.clone());
            continue;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, value)) if client.attached_long => (name, Some(value.to_string())),
                Some(_) => return None,
                None => (long, None),
            };
            let found = specs.iter().find(|s| s.long == name).or_else(|| {
                let mut matches = specs.iter().filter(|s| client.prefixes && s.long.starts_with(name));
                matches.next().filter(|_| matches.next().is_none())
            });
            let spec = match found {
                Some(spec) => spec,
                None if client.negations => {
                    let off = name.strip_prefix("no-").and_then(|n| specs.iter().find(|s| s.long == n && !s.value))?;
                    options.push((off.long, Some(OFF.to_string())));
                    continue;
                }
                None => return None,
            };
            let value = match (spec.value, attached) {
                (true, None) => {
                    i += 1;
                    Some(words.get(i - 1)?.clone())
                }
                (_, value) => value,
            };
            options.push((spec.long, value));
            continue;
        }
        let letters = &word[1..];
        for (at, c) in letters.char_indices() {
            let spec = specs.iter().find(|s| s.short == Some(c))?;
            if !spec.value {
                options.push((spec.long, None));
                continue;
            }
            let rest = &letters[at + c.len_utf8()..];
            let value = if rest.is_empty() {
                i += 1;
                words.get(i - 1)?.clone()
            } else {
                rest.to_string()
            };
            options.push((spec.long, Some(value)));
            break;
        }
    }
    Some((options, operands))
}

/// The value a `--no-NAME` flag is recorded with: no word holds a NUL.
const OFF: &str = "\0off";

/// Whether the last of `names` given is on.
fn given(options: &[(&str, Option<String>)], names: &[&str]) -> bool {
    options.iter().rev().find(|(o, _)| names.contains(o)).is_some_and(|(_, v)| v.as_deref() != Some(OFF))
}

fn unresolved(text: &str) -> bool {
    crate::runners::unresolved(text)
}

/// The request `words` makes when it's `curl`, `wget` or `gh api`, else None.
pub fn request(words: &[String]) -> Option<Request> {
    let (name, args) = words.split_first()?;
    let unknown = || Request { reads: false, unseen_body: true, unseen_fields: Vec::new() };
    let mut request = Request { reads: false, unseen_body: false, unseen_fields: Vec::new() };
    match crate::runners::file_name(name) {
        "curl" => {
            let Some((options, _)) = read(&CURL_CLIENT, args) else { return Some(unknown()) };
            let has = |names: &[&str]| given(&options, names);
            let body = ["data", "data-ascii", "data-binary", "data-raw", "data-urlencode", "json", "form", "form-string"];
            for (option, value) in &options {
                let value = value.as_deref().unwrap_or_default();
                let from_file = match *option {
                    "data" | "data-ascii" | "data-binary" | "json" => value.starts_with('@'),
                    // `content`, `=content`, `name=content`, `@file`, `name@file`.
                    "data-urlencode" => !value.contains('=') && value.contains('@'),
                    "form" => value.split_once('=').is_none_or(|(_, v)| v.starts_with(['@', '<'])),
                    "upload-file" => true,
                    _ => false,
                };
                request.unseen_body |= from_file || (body.contains(option) && unresolved(value));
            }
            let method = options.iter().rev().find(|(o, _)| *o == "request").map(|(_, v)| v.clone().unwrap_or_default());
            request.reads = match method {
                _ if has(&["config", "next"]) => false,
                Some(method) => !unresolved(&method) && matches!(method.as_str(), "GET" | "HEAD"),
                None if has(&["upload-file"]) => false,
                None if has(&body) => has(&["get"]),
                None => true,
            };
        }
        "wget" => {
            let Some((options, _)) = read(&WGET_CLIENT, args) else { return Some(unknown()) };
            let has = |names: &[&str]| given(&options, names);
            for (option, value) in &options {
                let value = value.as_deref().unwrap_or_default();
                request.unseen_body |= matches!(*option, "post-file" | "body-file") || (matches!(*option, "post-data" | "body-data") && unresolved(value));
            }
            let method = options.iter().rev().find(|(o, _)| *o == "method").map(|(_, v)| v.clone().unwrap_or_default());
            request.reads = match method {
                _ if has(&["execute", "config"]) => false,
                Some(method) => !unresolved(&method) && matches!(method.as_str(), "GET" | "HEAD"),
                None => !has(&["post-data", "post-file", "body-data", "body-file"]),
            };
        }
        "gh" if args.first().is_some_and(|a| a == "api") => {
            let Some((options, _)) = read(&GH_API_CLIENT, &args[1..]) else { return Some(unknown()) };
            let mut fields = false;
            for (option, value) in &options {
                let value = value.as_deref().unwrap_or_default();
                match *option {
                    "input" => request.unseen_body = true,
                    "field" | "raw-field" => {
                        fields = true;
                        let (key, text) = value.split_once('=').unwrap_or((value, ""));
                        if unresolved(key) {
                            request.unseen_body = true;
                        } else if unresolved(text) || (*option == "field" && text.starts_with('@')) {
                            request.unseen_fields.push(key.to_string());
                        }
                    }
                    _ => {}
                }
            }
            let method = options.iter().rev().find(|(o, _)| *o == "method").map(|(_, v)| v.clone().unwrap_or_default());
            request.reads = match method {
                Some(method) => !unresolved(&method) && matches!(method.as_str(), "GET" | "HEAD"),
                None => !fields && !request.unseen_body,
            };
        }
        _ => return None,
    }
    Some(request)
}

const CURL_CLIENT: Client = Client { table: CURL, prefixes: false, negations: true, attached_long: false };
const WGET_CLIENT: Client = Client { table: WGET, prefixes: true, negations: true, attached_long: true };
const GH_API_CLIENT: Client = Client { table: GH_API, prefixes: false, negations: false, attached_long: true };

const CURL: &[&str] = &[
    " abstract-unix-socket=", " alt-svc=", " anyauth", "a append", " aws-sigv4=", " basic", " ca-native", " cacert=", " capath=",
    "E cert=", " cert-status", " cert-type=", " ciphers=", " compressed", " compressed-ssh", "K config=", " connect-timeout=",
    " connect-to=", "C continue-at=", "b cookie=", "c cookie-jar=", " create-dirs", " create-file-mode=", " crlf", " crlfile=",
    " curves=", "d data=", " data-ascii=", " data-binary=", " data-raw=", " data-urlencode=", " delegation=", " digest",
    "q disable", " disable-eprt", " disable-epsv", " disallow-username-in-url", " dns-interface=", " dns-ipv4-addr=",
    " dns-ipv6-addr=", " dns-servers=", " doh-cert-status", " doh-insecure", " doh-url=", " dump-ca-embed", "D dump-header=",
    " ech=", " egd-file=", " engine=", " etag-compare=", " etag-save=", " expect100-timeout=", "f fail", " fail-early",
    " fail-with-body", " false-start", "F form=", " form-escape", " form-string=", " ftp-account=", " ftp-alternative-to-user=",
    " ftp-create-dirs", " ftp-method=", " ftp-pasv", "P ftp-port=", " ftp-pret", " ftp-skip-pasv-ip", " ftp-ssl-ccc",
    " ftp-ssl-ccc-mode=", " ftp-ssl-control", "G get", "g globoff", " happy-eyeballs-timeout-ms=", " haproxy-clientip=",
    " haproxy-protocol", "I head", "H header=", "h help=", " hostpubmd5=", " hostpubsha256=", " hsts=", " http0.9", "0 http1.0",
    " http1.1", " http2", " http2-prior-knowledge", " http3", " http3-only", " ignore-content-length", "k insecure",
    " interface=", " ip-tos=", " ipfs-gateway=", "4 ipv4", "6 ipv6", " json=", "j junk-session-cookies", " keepalive-cnt=",
    " keepalive-time=", " key=", " key-type=", " krb=", " libcurl=", " limit-rate=", "l list-only", " local-port=", "L location",
    " location-trusted", " login-options=", " mail-auth=", " mail-from=", " mail-rcpt=", " mail-rcpt-allowfails", "M manual",
    " max-filesize=", " max-redirs=", "m max-time=", " metalink", " mptcp", " negotiate", "n netrc", " netrc-file=",
    " netrc-optional", ": next", " no-alpn", "N no-buffer", " no-clobber", " no-keepalive", " no-npn", " no-progress-meter",
    " no-sessionid", " noproxy=", " ntlm", " ntlm-wb", " oauth2-bearer=", "o output=", " output-dir=", "Z parallel",
    " parallel-immediate", " parallel-max=", " pass=", " path-as-is", " pinnedpubkey=", " post301", " post302", " post303",
    " preproxy=", "# progress-bar", " proto=", " proto-default=", " proto-redir=", "x proxy=", " proxy-anyauth", " proxy-basic",
    " proxy-ca-native", " proxy-cacert=", " proxy-capath=", " proxy-cert=", " proxy-cert-type=", " proxy-ciphers=",
    " proxy-crlfile=", " proxy-digest", " proxy-header=", " proxy-http2", " proxy-insecure", " proxy-key=", " proxy-key-type=",
    " proxy-negotiate", " proxy-ntlm", " proxy-pass=", " proxy-pinnedpubkey=", " proxy-service-name=", " proxy-ssl-allow-beast",
    " proxy-ssl-auto-client-cert", " proxy-tls13-ciphers=", " proxy-tlsauthtype=", " proxy-tlspassword=", " proxy-tlsuser=",
    " proxy-tlsv1", "U proxy-user=", " proxy1.0=", "p proxytunnel", " pubkey=", "Q quote=", " random-file=", "r range=", " rate=",
    " raw", "e referer=", "J remote-header-name", "O remote-name", " remote-name-all", "R remote-time", " remove-on-error",
    "X request=", " request-target=", " resolve=", " retry=", " retry-all-errors", " retry-connrefused", " retry-delay=",
    " retry-max-time=", " sasl-authzid=", " sasl-ir", " service-name=", "S show-error", "i show-headers", " sigalgs=", "s silent",
    " skip-existing", " socks4=", " socks4a=", " socks5=", " socks5-basic", " socks5-gssapi", " socks5-gssapi-nec",
    " socks5-gssapi-service=", " socks5-hostname=", "Y speed-limit=", "y speed-time=", " ssl", " ssl-allow-beast",
    " ssl-auto-client-cert", " ssl-no-revoke", " ssl-reqd", " ssl-revoke-best-effort", " ssl-sessions=", "2 sslv2", "3 sslv3",
    " stderr=", " styled-output", " suppress-connect-headers", " tcp-fastopen", " tcp-nodelay", "t telnet-option=",
    " tftp-blksize=", " tftp-no-options", "z time-cond=", " tls-earlydata", " tls-max=", " tls13-ciphers=", " tlsauthtype=",
    " tlspassword=", " tlsuser=", "1 tlsv1", " tlsv1.0", " tlsv1.1", " tlsv1.2", " tlsv1.3", " tr-encoding", " trace=",
    " trace-ascii=", " trace-config=", " trace-ids", " trace-time", " unix-socket=", "T upload-file=", " upload-flags=", " url=",
    " url-query=", "B use-ascii", "u user=", "A user-agent=", " variable=", "v verbose", "V version", " vlan-priority=",
    "w write-out=", " xattr",
];
const WGET: &[&str] = &[
    "V version", "h help", "b background", "e execute=", "o output-file=", "a append-output=", "d debug", "q quiet", "v verbose",
    " no-verbose", " report-speed=", "i input-file=", "F force-html", "B base=", " config=", " no-config", " rejected-log=",
    "t tries=", " retry-connrefused", " retry-on-host-error", " retry-on-http-error=", "O output-document=", " no-clobber",
    " no-netrc", "c continue", " start-pos=", " progress=", " show-progress", "N timestamping", " no-if-modified-since",
    " no-use-server-timestamps", "S server-response", " spider", "T timeout=", " dns-timeout=", " connect-timeout=",
    " read-timeout=", "w wait=", " waitretry=", " random-wait", " no-proxy", "Q quota=", " bind-address=", " limit-rate=",
    " no-dns-cache", " restrict-file-names=", " ignore-case", "4 inet4-only", "6 inet6-only", " prefer-family=", " user=",
    " password=", " ask-password", " use-askpass=", " no-iri", " local-encoding=", " remote-encoding=", " unlink", " xattr",
    " no-directories", "x force-directories", " no-host-directories", " protocol-directories", "P directory-prefix=",
    " cut-dirs=", " http-user=", " http-password=", " no-cache", " default-page=", "E adjust-extension", " ignore-length",
    " header=", " compression=", " max-redirect", " proxy-user=", " proxy-password=", " referer=", " save-headers",
    "U user-agent=", " no-http-keep-alive", " no-cookies", " load-cookies=", " save-cookies=", " keep-session-cookies",
    " post-data=", " post-file=", " method=", " body-data=", " body-file=", " content-disposition", " content-on-error",
    " auth-no-challenge", " secure-protocol=", " https-only", " no-check-certificate", " certificate=", " certificate-type=",
    " private-key=", " private-key-type=", " ca-certificate=", " ca-directory=", " crl-file=", " pinnedpubkey=", " ciphers=",
    " no-hsts", " hsts-file", " ftp-user=", " ftp-password=", " no-remove-listing", " no-glob", " no-passive-ftp",
    " preserve-permissions", " retr-symlinks", " ftps-implicit", " ftps-resume-ssl", " ftps-clear-data-connection",
    " ftps-fallback-to-ftp", " warc-file=", " warc-header=", " warc-max-size=", " warc-cdx", " warc-dedup=",
    " no-warc-compression", " no-warc-digests", " no-warc-keep-log", " warc-tempdir=", "r recursive", "l level=", " delete-after",
    "k convert-links", " convert-file-only", " backups=", "K backup-converted", "m mirror", "p page-requisites",
    " strict-comments", "A accept=", "R reject=", " accept-regex=", " reject-regex=", " regex-type=", "D domains=",
    " exclude-domains=", " follow-ftp", " follow-tags=", " ignore-tags=", "H span-hosts", "L relative", "I include-directories=",
    " trust-server-names", "X exclude-directories=", " no-parent", "n no=",
];
const GH_API: &[&str] = &[
    " cache=", "F field=", "H header=", " hostname=", "i include", " input=", "q jq=", "X method=", " paginate", "p preview=", "f raw-field=", " silent", "t template=", " verbose", " help",
];
