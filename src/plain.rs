//! Turn raw terminal output into plain text lines: strips escape sequences,
//! normalizes CRLF, and resolves carriage-return overwrites (progress bars)
//! by keeping what the line ended up showing.

#[derive(Clone, Copy, PartialEq)]
enum State {
    Normal,
    Esc,
    EscIntermediate,
    Csi,
    /// OSC (terminated by BEL or ST, `in_osc`) or DCS/SOS/PM/APC (ST only).
    Str,
    StrEsc,
}

pub struct Plain {
    state: State,
    in_osc: bool,
    line: Vec<u8>,
    pending_cr: bool,
}

impl Default for Plain {
    fn default() -> Self {
        Self {
            state: State::Normal,
            in_osc: false,
            line: Vec::new(),
            pending_cr: false,
        }
    }
}

impl Plain {
    /// Feed raw bytes; complete lines (with `\n`) are appended to `out`.
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<u8>) {
        for &b in data {
            match self.state {
                State::Normal => match b {
                    0x1b => self.state = State::Esc,
                    b'\n' => {
                        self.pending_cr = false;
                        out.extend_from_slice(&self.line);
                        out.push(b'\n');
                        self.line.clear();
                    }
                    b'\r' => self.pending_cr = true,
                    0x08 => {
                        // backspace: drop the last (possibly multi-byte) char
                        while let Some(c) = self.line.pop() {
                            if c & 0xc0 != 0x80 {
                                break;
                            }
                        }
                    }
                    b'\t' => self.push(b),
                    0x00..=0x1f | 0x7f => {}
                    _ => self.push(b),
                },
                State::Esc => {
                    self.state = match b {
                        b'[' => State::Csi,
                        b']' => {
                            self.in_osc = true;
                            State::Str
                        }
                        b'P' | b'X' | b'^' | b'_' => {
                            self.in_osc = false;
                            State::Str
                        }
                        0x20..=0x2f => State::EscIntermediate,
                        _ => State::Normal,
                    }
                }
                State::EscIntermediate => {
                    if !(0x20..=0x2f).contains(&b) {
                        self.state = State::Normal;
                    }
                }
                State::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.state = State::Normal;
                    }
                }
                State::Str => match b {
                    0x07 if self.in_osc => self.state = State::Normal,
                    0x1b => self.state = State::StrEsc,
                    _ => {}
                },
                State::StrEsc => {
                    self.state = if b == b'\\' {
                        State::Normal
                    } else {
                        State::Str
                    };
                }
            }
        }
    }

    fn push(&mut self, b: u8) {
        if self.pending_cr {
            self.pending_cr = false;
            self.line.clear();
        }
        self.line.push(b);
    }

    /// Flush an unterminated last line.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if !self.line.is_empty() {
            out.extend_from_slice(&self.line);
            out.push(b'\n');
            self.line.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(input: &[u8]) -> String {
        let mut p = Plain::default();
        let mut out = Vec::new();
        p.feed(input, &mut out);
        p.finish(&mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn strips_sgr_and_crlf() {
        assert_eq!(plain(b"\x1b[32mok\x1b[0m 1\r\nnext\r\n"), "ok 1\nnext\n");
    }

    #[test]
    fn carriage_return_overwrites() {
        assert_eq!(plain(b"10%\r50%\r100%\ndone"), "100%\ndone\n");
    }

    #[test]
    fn strips_osc_both_terminators() {
        assert_eq!(
            plain(b"\x1b]0;title\x07a\x1b]7501;state=done\x1b\\b\n"),
            "ab\n"
        );
    }

    #[test]
    fn split_across_chunks() {
        let mut p = Plain::default();
        let mut out = Vec::new();
        p.feed(b"\x1b[3", &mut out);
        p.feed(b"1mred\x1b[0", &mut out);
        p.feed(b"m\n", &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "red\n");
    }

    #[test]
    fn charset_designation() {
        assert_eq!(plain(b"\x1b(Bx\n"), "x\n");
    }
}
