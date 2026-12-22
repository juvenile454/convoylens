//! Windows path robustness: central `file:` URI decoding (SYNTHETIC inputs only).
//!
//! Pure functions only: no test touches the file system or a network path. Windows
//! behaviour is covered with an explicit `HostOs::Windows`, so every test runs on every OS.

use convoylens_adapters::common::{decode_file_uri, decode_file_uri_for};
use convoylens_adapters::locations::HostOs;

const WIN: HostOs = HostOs::Windows;
const LINUX: HostOs = HostOs::Linux;
const MAC: HostOs = HostOs::Macos;

fn check(table: &[(&str, Option<&str>)], os: HostOs) {
    for (input, expected) in table {
        assert_eq!(
            decode_file_uri_for(input, os).as_deref(),
            *expected,
            "{os:?}: {input:?}"
        );
    }
}

/// Regression: a non-ASCII character across the old fixed byte cut
/// (`trimmed[..7]`, `after_scheme[..10]`) used to panic. Now it is a clean `None`/value.
#[test]
fn non_ascii_at_the_old_cut_never_panics() {
    // `file:/` is 6 bytes; `€` spans bytes 6..9, so byte 7 is inside the character.
    assert_eq!(decode_file_uri("file:/€x"), Some("/€x".to_string()));
    // `localhos` is 8 bytes; `€` spans 8..11, so byte 10 is inside the character.
    assert_eq!(decode_file_uri("file://localhos€/x"), None);
    for raw in [
        "ä",
        "äöüß",
        "fil€",
        "file€",
        "file:€",
        "file://€",
        "file:///€",
    ] {
        for os in [WIN, LINUX, MAC] {
            let _ = decode_file_uri_for(raw, os);
        }
    }
}

/// Rules that are the same on every OS.
#[test]
fn uri_table_shared_rules() {
    let table: &[(&str, Option<&str>)] = &[
        // Drive letter URIs (also VS Code's encoded colon), as before on every OS.
        (
            "file:///C:/Users/Alice/My%20Project",
            Some("C:/Users/Alice/My Project"),
        ),
        ("file:///c%3A/Users/alice/proj", Some("c:/Users/alice/proj")),
        ("file://C:/Users/a", Some("C:/Users/a")),
        ("file:C:/Users/a", Some("C:/Users/a")),
        // Scheme and `localhost` in any case.
        ("FILE:///home/u/p", Some("/home/u/p")),
        ("File://LocalHost/home/u/p", Some("/home/u/p")),
        ("file:/home/u/p", Some("/home/u/p")),
        // Percent-encoding: space, Unicode (UTF-8 byte sequences), `%`, `?`, `#`.
        ("file:///home/u/my%20repo", Some("/home/u/my repo")),
        (
            "file:///home/u/%C3%A4%E2%82%AC%F0%9F%A6%80",
            Some("/home/u/ä€🦀"),
        ),
        ("file:///home/u/raw-äö", Some("/home/u/raw-äö")),
        ("file:///home/u/100%25", Some("/home/u/100%")),
        ("file:///home/u/%2541", Some("/home/u/%41")),
        ("file:///home/u/a%3Fb%23c", Some("/home/u/a?b#c")),
        ("file:///home/u/a?query#frag", Some("/home/u/a")),
        ("file:///home/u/a#frag?x", Some("/home/u/a")),
        // Invalid encoding: `None`, never a lossy or partial path.
        ("file:///home/u/a%", None),
        ("file:///home/u/a%2", None),
        ("file:///home/u/a%zz", None),
        ("file:///home/u/%FF", None),
        ("file:///home/u/%C3", None),
        ("file:///home/u/a%00b", None),
        // UNC / remote hosts / device / verbatim-non-disk: `None` before any access.
        ("file://server/share/x", None),
        ("file:////server/share/x", None),
        ("file://///server/share/x", None),
        (r"\\server\share\x", None),
        ("//server/share/x", None),
        (r"\\?\UNC\server\share\x", None),
        (r"\\.\C:\x", None),
        (r"\\.\pipe\x", None),
        (r"\\?\GLOBALROOT\Device\x", None),
        (r"\\?\Volume{0000}\x", None),
        // Other schemes are no local paths (Cursor `fsPath` hint).
        ("vscode-remote://ssh-remote+box/home/a", None),
        ("vscode-remote:/home/a", None),
        ("https://example.invalid/x", None),
        ("untitled:Untitled-1", None),
        ("vscode-userdata:/x", None),
        // Empty, relative or path-less URIs.
        ("", None),
        ("   ", None),
        ("file:", None),
        ("file://", None),
        ("file://localhost", None),
        ("file:relative/x", None),
        // Plain paths pass through (no percent-decoding of plain paths).
        ("/plain/path", Some("/plain/path")),
        ("  /plain/path  ", Some("/plain/path")),
        ("/plain/a%20b", Some("/plain/a%20b")),
    ];
    for os in [WIN, LINUX, MAC] {
        check(table, os);
    }
}

/// Windows: verbatim drive prefixes are dropped and `\`/`/` are normalized to `/`.
#[test]
fn uri_table_windows() {
    check(
        &[
            (r"\\?\C:\Users\alice\proj", Some("C:/Users/alice/proj")),
            (r"//?/C:/Users/alice/proj", Some("C:/Users/alice/proj")),
            (r"C:\Users\alice\proj", Some("C:/Users/alice/proj")),
            (r"C:\Users/alice\my proj", Some("C:/Users/alice/my proj")),
            ("file:///C:%5CUsers%5Calice", Some("C:/Users/alice")),
            ("file:///C:/a%5Cb", Some("C:/a/b")),
            // An encoded UNC prefix is still UNC once `\` is a separator.
            ("file:///%5C%5Cserver%5Cshare", None),
            (r"/\server\share", None),
            (r"\/server/share", None),
        ],
        WIN,
    );
}

/// Unix: `\` is an ordinary file name character and is never rewritten.
#[test]
fn uri_table_unix() {
    let table: &[(&str, Option<&str>)] = &[
        (r"\\?\C:\Users\alice\proj", Some(r"C:\Users\alice\proj")),
        (r"C:\Users\alice\proj", Some(r"C:\Users\alice\proj")),
        (r"/home/u/a\b", Some(r"/home/u/a\b")),
        ("file:///home/u/a%5Cb", Some(r"/home/u/a\b")),
        ("file:///C:%5CUsers%5Calice", Some(r"C:\Users\alice")),
        // `/\name` is a directory named `\name` under `/` on Unix, not UNC.
        ("file:///%5C%5Cserver%5Cshare", Some(r"/\\server\share")),
    ];
    check(table, LINUX);
    check(table, MAC);
}

/// The host-OS wrapper equals the explicit form for the compiled OS.
#[test]
fn host_wrapper_matches_current_os() {
    for raw in [
        "file:///C:/Users/a%20b",
        r"C:\Users\a",
        "file:///home/u/a%5Cb",
        "file://server/x",
    ] {
        assert_eq!(
            decode_file_uri(raw),
            decode_file_uri_for(raw, HostOs::current())
        );
    }
}
