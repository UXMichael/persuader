//! Conversion between file paths and the `file://` URIs of the Language
//! Server Protocol, for Unix and Windows paths.

use std::path::{Path, PathBuf};

/// Bytes kept as they are in a URI path; everything else is percent-encoded.
fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':')
}

/// The `file://` URI of an absolute path.
pub fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    // `C:/x` (Windows) becomes `/C:/x`; UNC paths (`//server/share`) keep their host.
    let text = if text.starts_with('/') {
        text
    } else {
        format!("/{text}")
    };
    let mut uri = String::from("file://");
    for byte in text.bytes() {
        if is_unreserved(byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The path of a `file://` URI, or `None` for other schemes.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    let bytes = decoded.as_bytes();
    // `/C:/x` or `/c%3A/x` (Windows drive letter).
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let path = format!("{drive}:{}", &decoded[3..]);
        return Some(PathBuf::from(if cfg!(windows) {
            path.replace('/', "\\")
        } else {
            path
        }));
    }
    if !decoded.starts_with('/') {
        // `file://server/share/x` (UNC path).
        return Some(PathBuf::from(format!("//{decoded}")));
    }
    Some(PathBuf::from(decoded))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && bytes[index + 1].is_ascii_hexdigit()
            && bytes[index + 2].is_ascii_hexdigit()
            && let Ok(value) = u8::from_str_radix(&text[index + 1..index + 3], 16)
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A key that identifies a file: paths compare case-insensitively and with
/// either slash on Windows.
pub fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('/', "\\").to_lowercase()
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_paths_round_trip_with_encoding() {
        let path = Path::new("/home/me/my project/src/main.rs");
        let uri = path_to_uri(path);
        assert_eq!(uri, "file:///home/me/my%20project/src/main.rs");
        assert_eq!(uri_to_path(&uri).unwrap(), path);
        assert_eq!(
            uri_to_path("file:///home/%C3%A4/x.rs").unwrap(),
            Path::new("/home/ä/x.rs")
        );
        assert!(uri_to_path("untitled:Untitled-1").is_none());
    }

    #[test]
    fn windows_drive_letters_are_normalized() {
        assert_eq!(
            path_to_uri(Path::new("C:\\Users\\me\\a.ts")),
            "file:///C:/Users/me/a.ts"
        );
        let path = uri_to_path("file:///c%3A/Users/me/a.ts").unwrap();
        let expected = if cfg!(windows) {
            "C:\\Users\\me\\a.ts"
        } else {
            "C:/Users/me/a.ts"
        };
        assert_eq!(path, Path::new(expected));
    }
}
