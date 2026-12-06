//! Language servers (spec: section 2, LSP): a small client for the Language Server Protocol, the
//! table of servers per language and how they're found, and position conversions. UI-free; the
//! app connects it to the editor.

pub mod client;
pub mod positions;
pub mod servers;
pub mod transport;

pub use client::{Client, LspError, ServerEvent};
pub use lsp_types;
pub use positions::Encoding;
pub use servers::{Locator, Resolution, ServerSpec};

/// `file://` URI for an absolute path (percent-encoding anything but unreserved characters and `/`).
pub fn file_uri(path: &std::path::Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(byte as char),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

/// The path of a `file://` URI.
pub fn uri_path(uri: &str) -> Option<std::path::PathBuf> {
    crate::ipc::path_from_file_url(uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_round_trip() {
        let path = std::path::Path::new("/tmp/My Repo/src/café.rs");
        let uri = file_uri(path);
        assert_eq!(uri, "file:///tmp/My%20Repo/src/caf%C3%A9.rs");
        assert_eq!(uri_path(&uri).as_deref(), Some(path));
    }
}
