//! LSP's framing: `Content-Length: N\r\n\r\n` followed by N bytes of JSON.

use std::io::{self, BufRead, Write};

use serde_json::Value;

/// Reads one message; `Ok(None)` at the end of the stream.
pub fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue; // stray blank line before the headers
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_message(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_several_messages_in_one_stream() {
        let mut buffer = Vec::new();
        write_message(&mut buffer, &json!({"id": 1, "result": "ünïcode"})).unwrap();
        write_message(&mut buffer, &json!({"method": "x"})).unwrap();
        let mut reader = io::BufReader::new(&buffer[..]);
        assert_eq!(read_message(&mut reader).unwrap(), Some(json!({"id": 1, "result": "ünïcode"})));
        assert_eq!(read_message(&mut reader).unwrap(), Some(json!({"method": "x"})));
        assert_eq!(read_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn extra_headers_and_case_are_accepted() {
        let raw = b"content-length: 2\r\nContent-Type: application/vscode-jsonrpc\r\n\r\n{}";
        let mut reader = io::BufReader::new(&raw[..]);
        assert_eq!(read_message(&mut reader).unwrap(), Some(json!({})));
    }
}
