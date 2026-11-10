//! Program Status Protocol (OSC 7501) reports, so Rex shows a spinner while a
//! task runs and a done/error mark afterwards.

use std::io::Write;

pub enum Status<'a> {
    Working,
    Done(&'a str),
    Error(&'a str),
}

pub fn report(title: &str, status: Status) {
    let (state, msg) = match status {
        Status::Working => ("working", None),
        Status::Done(m) => ("done", Some(m)),
        Status::Error(m) => ("error", Some(m)),
    };
    let mut seq = format!(
        "\x1b]7501;state={state}:app=rextask:title={}",
        b64(&single_line(title))
    );
    if let Some(m) = msg {
        seq.push_str(":msg=");
        seq.push_str(&b64(&single_line(m)));
    }
    seq.push_str("\x1b\\");
    let mut out = std::io::stdout();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

fn single_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect()
}

fn b64(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = match chunk.len() {
            3 => (chunk[0] as u32) << 16 | (chunk[1] as u32) << 8 | chunk[2] as u32,
            2 => (chunk[0] as u32) << 16 | (chunk[1] as u32) << 8,
            _ => (chunk[0] as u32) << 16,
        };
        for i in 0..=chunk.len() {
            out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64() {
        assert_eq!(super::b64("hello"), "aGVsbG8");
        assert_eq!(super::b64("abc"), "YWJj");
        assert_eq!(super::b64("a"), "YQ");
    }
}
